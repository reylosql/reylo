//! A `.sql` file's batch: its statements, as T-SQL takes them with or without `;` between them, and
//! the one whose rows are the result. SQL Server's own describe types a batch's first result set,
//! following every path through it (`if`, `while`, `try`); the engine finds the statement that makes
//! that result set, so that its rules (the columns that are never NULL, the cardinality) read that
//! statement as they read a statement alone:
//!
//! - a statement makes a result set where it is a `select` that neither assigns variables
//!   (`select @n = count(*) …`) nor fills a table (`select … into`), a write with an `output` that
//!   fills no table, or an `exec`, whose procedure's result the engine has no statement of;
//! - the result always comes where its statement is at the batch's top level, after no `return`;
//!   elsewhere, in a branch, a loop, a `catch`, or a `try` whose `catch` doesn't end in a `throw`, it may
//!   not come, so a row count of one is at most one;
//! - its rules read it where no `set` before it turns off an option they rest on (`ansi_warnings`,
//!   `arithabort`, `concat_null_yields_null`, `ansi_nulls`, or `ansi_defaults`, which turns the
//!   first and the last off with it), and no statement the engine does not
//!   follow comes before it, as a `use` that moves the batch to another database, whose tables the
//!   rules would not be reading; with every `declare` before it, which the probe of its columns
//!   needs ([`crate::nulls`]).
//!
//! A batch the parser does not read, or one with a statement the engine does not follow, is typed by
//! the server's describe alone.

use std::any::TypeId;

use sqlparser::ast::{BinaryOperator, ConditionalStatements, DataType, Expr, GranteesType, OutputClause, Query, SelectItem, Set, SetSessionParamKind, Statement, TransactionModifier, Value};
use sqlparser::dialect::{Dialect, MsSqlDialect};
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError, ParserOptions};
use sqlparser::tokenizer::{Token, TokenWithSpan, Tokenizer};

/// The options whose `set … off` makes an expression NULL where the rules say it is not, or a name
/// in double quotes a string: `ansi_defaults off` turns `ansi_warnings`, `ansi_nulls` and
/// `quoted_identifier` off.
const NARROWING_OPTIONS: &[&str] = &["ansi_warnings", "arithabort", "concat_null_yields_null", "ansi_nulls", "ansi_defaults", "quoted_identifier"];

/// The words a T-SQL statement starts with, where one follows a `return`.
const STATEMENT_WORDS: &[Keyword] = &[
    Keyword::SELECT, Keyword::INSERT, Keyword::UPDATE, Keyword::DELETE, Keyword::MERGE, Keyword::WITH, Keyword::IF, Keyword::ELSE, Keyword::WHILE,
    Keyword::BEGIN, Keyword::END, Keyword::DECLARE, Keyword::SET, Keyword::EXEC, Keyword::EXECUTE, Keyword::PRINT, Keyword::THROW, Keyword::RAISERROR,
    Keyword::RETURN, Keyword::COMMIT, Keyword::ROLLBACK, Keyword::TRUNCATE, Keyword::WAITFOR,
];

/// T-SQL's reserved keywords, in byte order, which T-SQL takes as no identifier unless it is
/// bracketed or quoted (https://learn.microsoft.com/en-us/sql/t-sql/language-elements/reserved-keywords-transact-sql),
/// so never as an alias written without `as`. Where sqlparser's SQL Server dialect would take one as
/// such an alias, a statement on its own line after a select item or a table (`select @n = 1` then
/// `set @m = 2`, `select 1 as a` then `checkpoint`) would read as that alias, where the server runs
/// it as a statement of its own.
const RESERVED: &[&str] = &[
    "ADD", "ALL", "ALTER", "AND", "ANY", "AS", "ASC", "AUTHORIZATION", "BACKUP", "BEGIN", "BETWEEN", "BREAK", "BROWSE", "BULK", "BY", "CASCADE", "CASE",
    "CHECK", "CHECKPOINT", "CLOSE", "CLUSTERED", "COALESCE", "COLLATE", "COLUMN", "COMMIT", "COMPUTE", "CONSTRAINT", "CONTAINS", "CONTAINSTABLE", "CONTINUE",
    "CONVERT", "CREATE", "CROSS", "CURRENT", "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_USER", "CURSOR", "DATABASE", "DBCC", "DEALLOCATE",
    "DECLARE", "DEFAULT", "DELETE", "DENY", "DESC", "DISK", "DISTINCT", "DISTRIBUTED", "DOUBLE", "DROP", "DUMP", "ELSE", "END", "ERRLVL", "ESCAPE", "EXCEPT",
    "EXEC", "EXECUTE", "EXISTS", "EXIT", "EXTERNAL", "FETCH", "FILE", "FILLFACTOR", "FOR", "FOREIGN", "FREETEXT", "FREETEXTTABLE", "FROM", "FULL", "FUNCTION",
    "GOTO", "GRANT", "GROUP", "HAVING", "HOLDLOCK", "IDENTITY", "IDENTITYCOL", "IDENTITY_INSERT", "IF", "IN", "INDEX", "INNER", "INSERT", "INTERSECT", "INTO",
    "IS", "JOIN", "KEY", "KILL", "LEFT", "LIKE", "LINENO", "LOAD", "MERGE", "NATIONAL", "NOCHECK", "NONCLUSTERED", "NOT", "NULL", "NULLIF", "OF", "OFF",
    "OFFSETS", "ON", "OPEN", "OPENDATASOURCE", "OPENQUERY", "OPENROWSET", "OPENXML", "OPTION", "OR", "ORDER", "OUTER", "OVER", "PERCENT", "PIVOT", "PLAN",
    "PRECISION", "PRIMARY", "PRINT", "PROC", "PROCEDURE", "PUBLIC", "RAISERROR", "READ", "READTEXT", "RECONFIGURE", "REFERENCES", "REPLICATION", "RESTORE",
    "RESTRICT", "RETURN", "REVERT", "REVOKE", "RIGHT", "ROLLBACK", "ROWCOUNT", "ROWGUIDCOL", "RULE", "SAVE", "SCHEMA", "SECURITYAUDIT", "SELECT",
    "SEMANTICKEYPHRASETABLE", "SEMANTICSIMILARITYDETAILSTABLE", "SEMANTICSIMILARITYTABLE", "SESSION_USER", "SET", "SETUSER", "SHUTDOWN", "SOME", "STATISTICS",
    "SYSTEM_USER", "TABLE", "TABLESAMPLE", "TEXTSIZE", "THEN", "TO", "TOP", "TRAN", "TRANSACTION", "TRIGGER", "TRUNCATE", "TRY_CONVERT", "TSEQUAL", "UNION",
    "UNIQUE", "UNPIVOT", "UPDATE", "UPDATETEXT", "USE", "USER", "VALUES", "VARYING", "VIEW", "WAITFOR", "WHEN", "WHERE", "WHILE", "WITH", "WRITETEXT",
];

/// Whether a word is a reserved keyword, which names a table or a column only in brackets or quotes.
pub(crate) fn is_reserved(word: &str, quote: Option<char>) -> bool {
    quote.is_none() && RESERVED.binary_search(&word.to_ascii_uppercase().as_str()).is_ok()
}

/// Whether the word the parser just read is a reserved keyword, written bare.
fn reserved(parser: &Parser) -> bool {
    matches!(&parser.get_current_token().token, Token::Word(w) if is_reserved(&w.value, w.quote_style))
}

/// sqlparser's SQL Server dialect, with T-SQL's reserved keywords never an alias written without
/// `as` ([`RESERVED`]). It reports the SQL Server dialect's type, so every check the parser makes for
/// that dialect holds, and answers every other question as that dialect does. THROW, which that dialect
/// never takes for an alias, is no reserved keyword: a `throw` after a select item or a table is its name.
#[derive(Debug)]
struct TSql;

impl Dialect for TSql {
    fn dialect(&self) -> TypeId {
        TypeId::of::<MsSqlDialect>()
    }
    fn is_select_item_alias(&self, explicit: bool, kw: &Keyword, parser: &mut Parser) -> bool {
        *kw == Keyword::THROW || (explicit || !reserved(parser)) && MsSqlDialect {}.is_select_item_alias(explicit, kw, parser)
    }
    fn is_table_factor_alias(&self, explicit: bool, kw: &Keyword, parser: &mut Parser) -> bool {
        *kw == Keyword::THROW || (explicit || !reserved(parser)) && MsSqlDialect {}.is_table_factor_alias(explicit, kw, parser)
    }
    // Every other method the SQL Server dialect has of its own, as it answers it.
    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        MsSqlDialect {}.is_delimited_identifier_start(ch)
    }
    fn is_identifier_start(&self, ch: char) -> bool {
        MsSqlDialect {}.is_identifier_start(ch)
    }
    fn is_identifier_part(&self, ch: char) -> bool {
        MsSqlDialect {}.is_identifier_part(ch)
    }
    fn identifier_quote_style(&self, identifier: &str) -> Option<char> {
        MsSqlDialect {}.identifier_quote_style(identifier)
    }
    fn convert_type_before_value(&self) -> bool {
        MsSqlDialect {}.convert_type_before_value()
    }
    fn supports_outer_join_operator(&self) -> bool {
        MsSqlDialect {}.supports_outer_join_operator()
    }
    fn supports_dollar_as_money_prefix(&self) -> bool {
        MsSqlDialect {}.supports_dollar_as_money_prefix()
    }
    fn supports_connect_by(&self) -> bool {
        MsSqlDialect {}.supports_connect_by()
    }
    fn supports_eq_alias_assignment(&self) -> bool {
        MsSqlDialect {}.supports_eq_alias_assignment()
    }
    fn supports_try_convert(&self) -> bool {
        MsSqlDialect {}.supports_try_convert()
    }
    fn supports_boolean_literals(&self) -> bool {
        MsSqlDialect {}.supports_boolean_literals()
    }
    fn supports_named_fn_args_with_colon_operator(&self) -> bool {
        MsSqlDialect {}.supports_named_fn_args_with_colon_operator()
    }
    fn supports_named_fn_args_with_expr_name(&self) -> bool {
        MsSqlDialect {}.supports_named_fn_args_with_expr_name()
    }
    fn supports_named_fn_args_with_rarrow_operator(&self) -> bool {
        MsSqlDialect {}.supports_named_fn_args_with_rarrow_operator()
    }
    fn supports_start_transaction_modifier(&self) -> bool {
        MsSqlDialect {}.supports_start_transaction_modifier()
    }
    fn supports_end_transaction_modifier(&self) -> bool {
        MsSqlDialect {}.supports_end_transaction_modifier()
    }
    fn supports_set_stmt_without_operator(&self) -> bool {
        MsSqlDialect {}.supports_set_stmt_without_operator()
    }
    fn supports_table_versioning(&self) -> bool {
        MsSqlDialect {}.supports_table_versioning()
    }
    fn supports_nested_comments(&self) -> bool {
        MsSqlDialect {}.supports_nested_comments()
    }
    fn supports_object_name_double_dot_notation(&self) -> bool {
        MsSqlDialect {}.supports_object_name_double_dot_notation()
    }
    fn get_reserved_grantees_types(&self) -> &[GranteesType] {
        MsSqlDialect {}.get_reserved_grantees_types()
    }
    fn parse_statement(&self, parser: &mut Parser) -> Option<Result<Statement, ParserError>> {
        MsSqlDialect {}.parse_statement(parser)
    }
    fn get_next_precedence(&self, parser: &Parser) -> Option<Result<u8, ParserError>> {
        MsSqlDialect {}.get_next_precedence(parser)
    }
    /// The value a compound assignment gives its column ([`compound_assignments`]): `total + (…)`.
    fn parse_prefix(&self, parser: &mut Parser) -> Option<Result<Expr, ParserError>> {
        if !parser.consume_token(&compound()) {
            return None;
        }
        let mut value = || {
            let target = parser.parse_subexpr(u8::MAX)?;
            let op = operator(&parser.next_token().token).ok_or_else(|| ParserError::ParserError("no compound assignment".into()))?;
            Ok(Expr::BinaryOp { left: Box::new(target), op, right: Box::new(Expr::Nested(Box::new(parser.parse_expr()?))) })
        };
        Some(value())
    }
}

/// The token [`compound_assignments`] puts before the value of one, which no T-SQL holds.
fn compound() -> Token {
    Token::CustomBinaryOperator("compound assignment".into())
}

/// The operator of a compound assignment, `+=` to `^=`.
fn operator(t: &Token) -> Option<BinaryOperator> {
    Some(match t {
        Token::Plus => BinaryOperator::Plus,
        Token::Minus => BinaryOperator::Minus,
        Token::Mul => BinaryOperator::Multiply,
        Token::Div => BinaryOperator::Divide,
        Token::Mod => BinaryOperator::Modulo,
        Token::Ampersand => BinaryOperator::BitwiseAnd,
        Token::Pipe => BinaryOperator::BitwiseOr,
        Token::Caret => BinaryOperator::BitwiseXor,
        _ => return None,
    })
}

/// The batch's statements, as T-SQL takes them, with or without a `;` after each. sqlparser 0.63
/// reads that at a batch's top level alone: it stops for a `;` after each statement of a block
/// (`begin … end`, a `while`'s body), and reads a `return` with no value as returning the statement
/// after it. T-SQL wants neither, so the engine puts a `;` after such a `return`, and a `throw`, and where
/// the parser stops for one after a statement it has read whole. A column named with its table's schema is
/// read by the table's name alone ([`crate::qualified_names`]).
pub fn parse(sql: &str) -> Option<Vec<Statement>> {
    let dialect = TSql;
    let mut tokens = Tokenizer::new(&dialect, &text(sql)).tokenize_with_location().ok()?;
    split_arrow_at(&mut tokens);
    drop_hints(&mut tokens);
    openjson_paths(&mut tokens);
    hex_literals(&mut tokens);
    end_bare_statements(&mut tokens);
    compound_assignments(&mut tokens);
    plain_writes(&mut tokens);
    // Each try that stops for a `;` adds one, before a token that had none, so the tries are bounded.
    for _ in 0..=tokens.len() {
        let mut options = ParserOptions::new();
        options.require_semicolon_stmt_delimiter = false;
        let mut parser = Parser::new(&dialect).with_options(options).with_tokens_with_locations(tokens.clone());
        let error = match parser.parse_statements() {
            Ok(mut statements) => {
                crate::qualified_names::shorten(&mut statements);
                return Some(statements);
            }
            Err(e) => e.to_string(),
        };
        let next = parser.peek_token_ref();
        if !error.ends_with(&format!("Expected: ;, found: {}{}", next.token, next.span.start)) {
            return None;
        }
        let at = (parser.index()..tokens.len()).find(|&i| !matches!(tokens[i].token, Token::Whitespace(_))).unwrap_or(tokens.len());
        tokens.insert(at, TokenWithSpan::wrap(Token::SemiColon));
    }
    None
}

/// The batch as the parser is handed it. SQL Server ends a `--` comment at a carriage return as at a
/// line feed (the lexical rules' `carriage_return_ends_comment`), where sqlparser runs it on to the
/// line feed, so that the statement after a lone carriage return would be read as part of the
/// comment: each comment that ends at one, as the engine's lexer reads the batch, ends at a line
/// feed in its place, which keeps every offset.
pub fn text(sql: &str) -> std::borrow::Cow<'_, str> {
    let Ok(lexed) = crate::lex::lex(sql, crate::dialect::Dialect::Sqlserver) else { return sql.into() };
    let b = sql.as_bytes();
    let ends: Vec<usize> = lexed.opaque.iter().filter(|&&(start, end)| b[start..].starts_with(b"--") && b.get(end) == Some(&b'\r') && b.get(end + 1) != Some(&b'\n')).map(|&(_, end)| end).collect();
    if ends.is_empty() {
        return sql.into();
    }
    let mut out = b.to_vec();
    for end in ends {
        out[end] = b'\n';
    }
    String::from_utf8(out).map_or(sql.into(), Into::into)
}

/// `a<@p` compares `a` with the variable `@p`, where sqlparser reads Postgres's `<@` and the name `p`.
fn split_arrow_at(tokens: &mut [TokenWithSpan]) {
    for i in 1..tokens.len() {
        let (before, after) = tokens.split_at_mut(i);
        let (arrow, name) = (&mut before[i - 1], &mut after[0]);
        if let (Token::ArrowAt, Token::Word(w)) = (&arrow.token, &mut name.token) {
            if w.quote_style.is_none() && arrow.span.end == name.span.start {
                w.value.insert(0, '@');
                w.keyword = sqlparser::keywords::Keyword::NoKeyword;
                name.span.start.column -= 1;
                arrow.span.end.column -= 1;
                arrow.token = Token::Lt;
            }
        }
    }
}

/// Whether a statement ends with an `OPTION (…)`, which no query around it takes inside its parentheses.
pub fn hinted(sql: &str) -> bool {
    let Ok(mut tokens) = Tokenizer::new(&TSql, &text(sql)).tokenize_with_location() else { return false };
    let all = tokens.len();
    drop_hints(&mut tokens);
    tokens.len() < all
}

/// A statement without its `OPTION (…)`, whose hints say how the server runs it and never what it
/// returns: sqlparser reads none.
fn drop_hints(tokens: &mut Vec<TokenWithSpan>) {
    let (mut depth, mut hints, mut previous) = (0u32, None, None);
    let mut keep = vec![true; tokens.len()];
    for (i, t) in tokens.iter().enumerate() {
        match &t.token {
            Token::Whitespace(_) => continue,
            Token::LParen => {
                if depth == 0 && hints.is_none() {
                    hints = previous.filter(|&p: &usize| matches!(&tokens[p].token, Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case("option")));
                }
                depth += 1;
            }
            Token::RParen => {
                depth = depth.saturating_sub(1);
                if let Some(from) = hints.filter(|_| depth == 0) {
                    keep[from..=i].fill(false);
                    hints = None;
                }
            }
            _ => {}
        }
        previous = Some(i);
    }
    let mut kept = keep.into_iter();
    tokens.retain(|_| kept.next().unwrap_or(true));
}

/// sqlparser takes OPENJSON's second argument as a value, but tokenizes a path variable
/// as an identifier. A placeholder keeps its spelling and span, including in a probe.
fn openjson_paths(tokens: &mut [TokenWithSpan]) {
    let mut parens = Vec::new();
    let mut previous: Option<&Token> = None;
    let mut openjson = false;
    for t in tokens {
        match &t.token {
            Token::Whitespace(_) => continue,
            Token::LParen => parens.push(openjson),
            Token::RParen => {
                parens.pop();
            }
            Token::Word(w) if w.quote_style.is_none() && w.value.starts_with('@') && matches!(previous, Some(Token::Comma)) && parens.last() == Some(&true) => {
                t.token = Token::Placeholder(w.value.clone());
            }
            _ => {}
        }
        openjson = matches!(&t.token, Token::Word(w) if w.keyword == Keyword::OPENJSON && w.quote_style.is_none()) && !matches!(previous, Some(Token::Period));
        previous = Some(&t.token);
    }
}

/// sqlparser prints a hex literal as standard SQL's `X'0102'`, which T-SQL doesn't take. As a number
/// it keeps T-SQL's own spelling, `0x0102`, in every probe the engine prints.
fn hex_literals(tokens: &mut [TokenWithSpan]) {
    for t in tokens {
        if let Token::HexStringLiteral(digits) = &t.token {
            t.token = Token::Number(format!("0x{digits}"), false);
        }
    }
}

/// A `;` after each `return` that a statement follows, which returns no value, and after each `throw` with none before
/// an `end`. A `throw` right after `transaction` is the transaction's name to SQL Server, which raises nothing, so it goes.
fn end_bare_statements(tokens: &mut Vec<TokenWithSpan>) {
    let word = |t: &Token, of: &[Keyword]| matches!(t, Token::Word(w) if w.quote_style.is_none() && of.contains(&w.keyword));
    let space = |t: &TokenWithSpan| matches!(t.token, Token::Whitespace(_));
    let mut names = false;
    tokens.retain(|t| {
        let named = names && word(&t.token, &[Keyword::THROW]);
        if !space(t) {
            names = word(&t.token, &[Keyword::TRAN, Keyword::TRANSACTION]);
        }
        !named
    });
    let bare: [(Keyword, &[Keyword]); 2] = [(Keyword::RETURN, STATEMENT_WORDS), (Keyword::THROW, &[Keyword::END])];
    let mut i = 0;
    while i < tokens.len() {
        for (bare, before) in bare {
            if word(&tokens[i].token, &[bare]) && tokens[i + 1..].iter().find(|t| !space(t)).is_some_and(|t| word(&t.token, before)) {
                tokens.insert(i + 1, TokenWithSpan::wrap(Token::SemiColon));
            }
        }
        i += 1;
    }
}

/// `total *= a + b` gives `total` the value of `total * (a + b)`, in an UPDATE, a MERGE, a SET and a SELECT.
/// sqlparser reads no compound assignment, so one becomes the other, whose end the parser finds
/// ([`TSql::parse_prefix`]).
fn compound_assignments(tokens: &mut Vec<TokenWithSpan>) {
    let mut i = 1;
    while i + 1 < tokens.len() {
        if operator(&tokens[i].token).is_none() || tokens[i + 1].token != Token::Eq {
            i += 1;
            continue;
        }
        // The column's name, with its table's, or a variable's.
        let end = (0..i).rev().find(|&k| !matches!(tokens[k].token, Token::Whitespace(_))).map_or(0, |k| k + 1);
        let start = (0..end).rev().take_while(|&k| matches!(tokens[k].token, Token::Word(_) | Token::Period)).last().unwrap_or(end);
        let target: Vec<TokenWithSpan> = tokens[start..end].to_vec();
        let op = std::mem::replace(&mut tokens[i], TokenWithSpan::wrap(Token::Eq));
        let value = [TokenWithSpan::wrap(compound())].into_iter().chain(target).chain([op]);
        let added = value.clone().count();
        tokens.splice(i + 1..i + 2, value);
        i += added + 1;
    }
}

/// Whether a token is one of these words, bare.
fn is_word(t: &TokenWithSpan, of: &[Keyword]) -> bool {
    matches!(&t.token, Token::Word(w) if w.quote_style.is_none() && of.contains(&w.keyword))
}

/// The first token from `i` that isn't whitespace or a comment.
fn significant(tokens: &[TokenWithSpan], i: usize) -> usize {
    (i..tokens.len()).find(|&k| !matches!(tokens[k].token, Token::Whitespace(_))).unwrap_or(tokens.len())
}

/// The token after the parenthesis that closes the one at `open`.
fn closed(tokens: &[TokenWithSpan], open: usize) -> usize {
    let mut depth = 0;
    for (k, t) in tokens.iter().enumerate().skip(open) {
        match t.token {
            Token::LParen => depth += 1,
            Token::RParen if depth == 1 => return k + 1,
            Token::RParen => depth -= 1,
            _ => {}
        }
    }
    tokens.len()
}

/// Each write as sqlparser reads one. T-SQL's may have a hint on the table it writes (`merge t with (holdlock)
/// as x`), and an UPDATE or a DELETE a TOP, which only leaves rows out: neither says anything of the rows a
/// rule reads, so both go. An INSERT's and a MERGE's TOP stays, since without one they write rows for sure. A
/// DELETE may leave FROM out, name its table before a FROM of its own, and have its OUTPUT between the two
/// (`delete x output deleted.id from t x where …`), which sqlparser reads after both.
fn plain_writes(tokens: &mut Vec<TokenWithSpan>) {
    use Keyword::{AFTER, CASCADE, CASE, DELETE, DENY, END, FOR, FROM, GRANT, INSERT, INTO, MERGE, NO, OF, OUTPUT, PERCENT, REVOKE, SELECT, SET, THEN, TOP, UPDATE, WHERE, WITH};
    let mut previous: Option<TokenWithSpan> = None;
    let mut i = 0;
    while i < tokens.len() {
        let here = i;
        i += 1;
        let word = tokens[here].clone();
        if matches!(word.token, Token::Whitespace(_)) {
            continue;
        }
        // No statement starts in a MERGE's clause, a key's action, a trigger's events or a permission's list.
        let inside = previous.replace(word.clone()).is_some_and(|t| t.token == Token::Comma || is_word(&t, &[THEN, AFTER, FOR, OF, GRANT, DENY, REVOKE]));
        let mut at = significant(tokens, here + 1);
        // `on delete cascade`, where `set nocount on delete t` is two statements.
        let action = tokens.get(at).is_none_or(|t| is_word(t, &[CASCADE, NO, SET]));
        if inside || action || !is_word(&word, &[DELETE, INSERT, MERGE, UPDATE]) {
            continue;
        }
        let open = |tokens: &[TokenWithSpan], k: usize| tokens.get(k).is_some_and(|t| t.token == Token::LParen);
        if is_word(&word, &[DELETE, UPDATE]) && is_word(&tokens[at], &[TOP]) && open(tokens, significant(tokens, at + 1)) {
            let mut end = closed(tokens, significant(tokens, at + 1));
            // One that reads a table says something of its own.
            if tokens[at..end].iter().any(|t| is_word(t, &[SELECT])) {
                continue;
            }
            let percent = significant(tokens, end);
            if tokens.get(percent).is_some_and(|t| is_word(t, &[PERCENT])) {
                end = percent + 1;
            }
            tokens.drain(at..end);
            at = significant(tokens, at);
        }
        let first = tokens.get(at).is_some_and(|t| is_word(t, &[FROM, INTO])).then_some(at);
        let name = first.map_or(at, |k| significant(tokens, k + 1));
        let mut end = name + tokens[name.min(tokens.len())..].iter().take_while(|t| matches!(t.token, Token::Word(_) | Token::Period)).count();
        if end == name {
            continue;
        }
        let hint = significant(tokens, end);
        if tokens.get(hint).is_some_and(|t| is_word(t, &[WITH])) && open(tokens, significant(tokens, hint + 1)) {
            let close = closed(tokens, significant(tokens, hint + 1));
            tokens.drain(hint..close);
        }
        if !is_word(&word, &[DELETE]) {
            continue;
        }
        // Where a clause ends: at one of these words outside parentheses, or at the next statement.
        let clause = |tokens: &[TokenWithSpan], from: usize, words: &[Keyword]| {
            let (mut k, mut cases) = (from, 0);
            while let Some(t) = tokens.get(k) {
                if is_word(t, &[CASE]) {
                    cases += 1;
                } else if cases > 0 {
                    cases -= usize::from(is_word(t, &[END]));
                    k += 1;
                    continue;
                }
                let next = tokens.get(significant(tokens, k + 1));
                let starts = is_word(t, STATEMENT_WORDS) && !(is_word(t, &[WITH]) && next.is_some_and(|t| t.token == Token::LParen));
                if is_word(t, words) || starts || t.token == Token::SemiColon {
                    break;
                }
                k = if t.token == Token::LParen { closed(tokens, k) } else { k + 1 };
            }
            k
        };
        let output = significant(tokens, end);
        let sources = if tokens.get(output).is_some_and(|t| is_word(t, &[OUTPUT])) { clause(tokens, output, &[FROM, WHERE]) } else { output };
        if tokens.get(sources).is_some_and(|t| is_word(t, &[FROM])) {
            let condition = clause(tokens, sources + 1, &[WHERE]);
            tokens[output..condition].rotate_left(sources - output);
            if let Some(first) = first {
                tokens.remove(first);
            }
        } else if first.is_none() {
            tokens.splice(name..name, [TokenWithSpan::wrap(Token::make_keyword("FROM")), TokenWithSpan::wrap(Token::Whitespace(sqlparser::tokenizer::Whitespace::Space))]);
            end += 2;
        }
        i = end.min(tokens.len());
    }
}

/// The statement that makes a batch's result set, and how its rules may read it.
#[derive(Debug)]
pub struct Found<'a> {
    pub statement: &'a Statement,
    /// Whether the result comes whenever the batch runs.
    pub sure: bool,
    /// Whether the rules read the statement: a `select` or a write, after no `set` that turns off an
    /// option they rest on and no statement the engine does not follow.
    pub narrows: bool,
    /// The batch's `declare`s before the statement, each with its `;`, which a probe of its
    /// columns starts with.
    pub prelude: String,
    /// The variables declared before the statement, each with its type's name as SQL Server's
    /// catalog writes it ([`crate::cardinality::system_type`]: `real` of `float(24)`), but table
    /// variables.
    pub variables: Vec<(String, String)>,
}

/// What the engine reads of a batch.
#[derive(Debug, Default)]
pub struct Read<'a> {
    /// The statements that make a result set, in the order they stand: one, or one in each branch
    /// of an `if`.
    pub results: Vec<Found<'a>>,
    /// The most result sets a run of the batch may return: one path's statements add up, an `if`'s
    /// branches take the most of theirs, and a loop that makes rows may make them again.
    pub per_run: usize,
    /// Whether every statement is one the engine follows.
    pub understood: bool,
}

#[derive(Default)]
struct Walk<'a> {
    results: Vec<Found<'a>>,
    prelude: String,
    variables: Vec<(String, String)>,
    returned: bool,
    options_off: bool,
    unknown: bool,
}

/// The batch's result statements, as the module's rules read them.
pub fn read(statements: &[Statement]) -> Read<'_> {
    let mut walk = Walk::default();
    let per_run = visit(statements, false, &mut walk);
    Read { results: walk.results, per_run, understood: !walk.unknown }
}

/// The statements' result statements, into `w`, and the most result sets a run of them may return.
fn visit<'a>(statements: &'a [Statement], conditional: bool, w: &mut Walk<'a>) -> usize {
    let mut per_run = 0;
    let statements = lifted(statements);
    // sqlparser reads a `begin try` and its `end try` as statements beside those between them. Whether each open one's
    // may go unrun with no error.
    let mut open: Vec<bool> = Vec::new();
    for (i, statement) in statements.iter().copied().enumerate() {
        let before = w.results.len();
        let conditional = conditional || open.contains(&true);
        match statement {
            Statement::If(i) => {
                let mut most = 0;
                for block in std::iter::once(&i.if_block).chain(&i.elseif_blocks).chain(&i.else_block) {
                    most = most.max(visit(block_statements(&block.conditional_statements), true, w));
                }
                per_run += most;
            }
            Statement::While(l) => {
                if visit(loop_body(&l.while_block.conditional_statements).0, true, w) > 0 {
                    // A loop that makes rows makes them again on its next turn.
                    per_run += 2;
                }
            }
            Statement::StartTransaction { modifier: Some(TransactionModifier::Try), .. } => open.push(!rethrows(&statements[i + 1..])),
            Statement::StartTransaction { modifier: Some(TransactionModifier::Catch), .. } => open.push(true),
            Statement::Commit { end: true, modifier: Some(_), .. } => {
                open.pop();
            }
            // `begin … end` with no `transaction` is a block; `begin transaction` starts one.
            Statement::StartTransaction { statements, transaction: None, .. } => per_run += visit(statements, conditional, w),
            Statement::StartTransaction { .. } | Statement::Commit { .. } | Statement::Rollback { .. } => {}
            // sqlparser prints `declare @a int, @b int` as `DECLARE @a INT; @b INT`, so each is
            // written as a `declare` of its own.
            Statement::Declare { stmts } => {
                for declare in stmts {
                    w.prelude.push_str(&format!("DECLARE {declare};\n"));
                    if let (Some(name), Some(ty)) = (declare.names.first(), &declare.data_type) {
                        if !matches!(ty, DataType::Table(_) | DataType::NamedTable { .. }) {
                            w.variables.push((name.value.clone(), crate::cardinality::system_type(ty)));
                        }
                    }
                }
            }
            // An option's `set`, read as its names and its value: a variable's `set` changes none,
            // whatever text it assigns.
            Statement::Set(Set::SetSessionParam(SetSessionParamKind::Generic(option))) => {
                let named = |n: &String| NARROWING_OPTIONS.contains(&n.trim_matches(['[', ']', '"']).to_ascii_lowercase().as_str());
                if option.value.eq_ignore_ascii_case("off") && option.names.iter().any(named) {
                    w.options_off = true;
                }
            }
            Statement::Set(_) => {}
            Statement::Return(_) => w.returned = true,
            Statement::Print(_) | Statement::Throw(_) | Statement::RaisError { .. } => {}
            // A write, WITH-led or not, sends rows where its OUTPUT does.
            _ if crate::sqlserver::write(statement).is_some() => {
                if crate::sqlserver::write(statement).is_some_and(outputs) {
                    found(statement, conditional, true, w);
                }
            }
            Statement::Query(q) => {
                if makes_rows(q) {
                    found(statement, conditional, true, w);
                }
            }
            Statement::Execute { .. } => found(statement, conditional, false, w),
            _ => w.unknown = true,
        }
        // A statement that makes rows, met here rather than in a block, is one result set more.
        if matches!(statement, Statement::Query(_) | Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_) | Statement::Merge(_) | Statement::Execute { .. }) {
            per_run += w.results.len() - before;
        }
    }
    per_run
}

/// The statements in the order they stand, those sqlparser reads into a `while` past its one statement beside it.
fn lifted(statements: &[Statement]) -> Vec<&Statement> {
    let mut out = Vec::new();
    for statement in statements {
        out.push(statement);
        if let Statement::While(l) = statement {
            out.extend(lifted(loop_body(&l.while_block.conditional_statements).1));
        }
    }
    out
}

/// Whether the `catch` of the `try` that `rest` starts inside raises an error whenever it runs, by a `throw` of its own
/// or a `raiserror` of a severity written as one that is an error.
fn rethrows(rest: &[&Statement]) -> bool {
    let error = |severity: &Expr| matches!(severity, Expr::Value(v) if matches!(&v.value, Value::Number(n, _) if n.parse().is_ok_and(|n: u8| n > 10)));
    let (mut depth, mut caught) = (1, false);
    for statement in rest.iter().copied() {
        match statement {
            Statement::StartTransaction { modifier: Some(TransactionModifier::Try | TransactionModifier::Catch), .. } => {
                caught |= depth == 0;
                depth += 1;
            }
            Statement::Commit { end: true, modifier: Some(_), .. } => {
                depth -= 1;
                if caught && depth == 0 {
                    return false;
                }
            }
            Statement::Throw(_) if caught && depth == 1 => return true,
            Statement::RaisError { severity, .. } if caught && depth == 1 && error(severity) => return true,
            _ if caught && flatten(std::slice::from_ref(statement)).iter().any(|s| matches!(s, Statement::Return(_))) => return false,
            _ => {}
        }
    }
    false
}

/// Every statement of the batch, those in its blocks (`if`, `while`, `begin … end`) included, in
/// the order they stand.
pub fn flatten(statements: &[Statement]) -> Vec<&Statement> {
    let mut out = Vec::new();
    for statement in statements {
        match statement {
            Statement::If(i) => {
                for block in std::iter::once(&i.if_block).chain(&i.elseif_blocks).chain(&i.else_block) {
                    out.extend(flatten(block_statements(&block.conditional_statements)));
                }
            }
            Statement::While(l) => out.extend(flatten(block_statements(&l.while_block.conditional_statements))),
            Statement::StartTransaction { statements, transaction: None, .. } => out.extend(flatten(statements)),
            other => out.push(other),
        }
    }
    out
}

fn found<'a>(statement: &'a Statement, conditional: bool, readable: bool, w: &mut Walk<'a>) {
    w.results.push(Found { statement, sure: !conditional && !w.returned, narrows: readable && !w.options_off && !w.unknown, prelude: w.prelude.clone(), variables: w.variables.clone() });
}

fn block_statements(c: &ConditionalStatements) -> &[Statement] {
    match c {
        ConditionalStatements::Sequence { statements } => statements,
        ConditionalStatements::BeginEnd(b) => &b.statements,
    }
}

/// A `while`'s body, and the statements after the loop: without `begin … end` its body is one
/// statement, where sqlparser reads every statement up to the block's end into it.
fn loop_body(c: &ConditionalStatements) -> (&[Statement], &[Statement]) {
    match c {
        ConditionalStatements::Sequence { statements } => statements.split_at(statements.len().min(1)),
        ConditionalStatements::BeginEnd(b) => (&b.statements, &[]),
    }
}

/// Whether a write sends the rows of its OUTPUT, rather than filling a table with them.
fn outputs(write: &Statement) -> bool {
    matches!(crate::sqlserver::output(write), Some(OutputClause::Output { into_table: None, .. }))
}

/// Whether a `select` sends rows: one that fills a table (`into`) or assigns variables does not,
/// which its first arm says for a UNION's every arm. The parser reads `select @n = count(*)` as a
/// column named `@n`.
fn makes_rows(q: &Query) -> bool {
    crate::sqlserver::first_select(q).is_none_or(|s| s.into.is_none() && !s.projection.iter().any(|item| matches!(item, SelectItem::ExprWithAlias { alias, .. } if crate::reads::variable(alias))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn results(sql: &str) -> Vec<(String, bool, bool)> {
        let statements = parse(sql).unwrap_or_else(|| panic!("{sql} is not read"));
        read(&statements).results.iter().map(|f| (f.statement.to_string(), f.sure, f.narrows)).collect()
    }

    #[test]
    fn a_hex_literal_prints_as_tsql_writes_one() {
        let sql = "SELECT 0x0102, isnull(b, 0x), N'X''01''' FROM t WHERE b = 0xEE";
        assert_eq!(parse(sql).unwrap().iter().map(Statement::to_string).collect::<Vec<_>>(), [sql]);
    }

    #[test]
    fn reads_a_comparison_with_no_space_and_a_statement_without_its_hints() {
        let read = |sql: &str| parse(sql).map(|statements| statements.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "));
        for op in ["<", ">", "=", "<=", ">=", "<>", "!="] {
            assert_eq!(read(&format!("select id from t where n{op}@p_1 and n{op}@q")), read(&format!("select id from t where n {op} @p_1 and n {op} @q")), "{op}");
        }
        assert_eq!(read("select id from t where n<@p_1").unwrap(), "SELECT id FROM t WHERE n < @p_1");
        let plain = read("select id from t where n = @p order by id").unwrap();
        for hint in ["option (recompile)", "OPTION(maxdop 1, optimize for (@p = 1))", "option (use hint ('a)b'))"] {
            assert_eq!(read(&format!("select id from t where n = @p order by id {hint}")).as_deref(), Some(plain.as_str()), "{hint}");
        }
        assert_eq!(read("update t set n = 1 where id = 2 option (recompile); select id from t option (fast 1)").unwrap(), "UPDATE t SET n = 1 WHERE id = 2; SELECT id FROM t");
        // A statement the parser reads none of, which the loader's tests of what the engine does then rest on.
        assert_eq!(read("select id from t where 1 !< 0"), None);
        assert_eq!(read("select [option] (1) from t"), read("select [option](1) from t"));
    }

    #[test]
    fn finds_the_result_statement() {
        // Declarations, a variable's assignment and a write with no output make no rows.
        let sql = "declare @since datetime2 = dateadd(day, -7, sysutcdatetime())\nselect @n = count(*) from orders\ninsert into log (n) values (1)\nselect id from orders where placed_at > @since";
        assert_eq!(results(sql), [("SELECT id FROM orders WHERE placed_at > @since".to_string(), true, true)]);
        let statements = parse(sql).unwrap();
        assert!(read(&statements).results[0].prelude.starts_with("DECLARE @since"));
        // A branch's result may not come; a `return` before one makes it so too.
        assert_eq!(results("if @f = 1 select id from orders")[0].1, false);
        assert_eq!(results("if @f = 1 return; select id from orders")[0].1, false);
        // A `catch` runs only where its `try` fails, which then ends before its result does.
        let sure = |sql: &str| results(sql).iter().map(|found| found.1).collect::<Vec<_>>();
        assert_eq!(sure("begin try insert into t (a) values (1) end try begin catch select error_number() as code end catch"), [false]);
        assert_eq!(sure("begin try update t set a = 1 output inserted.a where id = 1 end try begin catch print 'no' end catch"), [false]);
        assert_eq!(sure("begin try begin tran; update t set a = 1 output inserted.a where id = 1; commit end try begin catch if @@trancount > 0 rollback; throw; end catch"), [true]);
        assert_eq!(sure("begin try update t set a = 1 output inserted.a end try begin catch if @f = 1 throw; end catch"), [false]);
        assert_eq!(sure("begin try update t set a = 1 output inserted.a end try begin catch if @f = 1 return; throw; end catch"), [false]);
        assert_eq!(sure("begin try begin try select 1 as a end try begin catch throw; end catch end try begin catch print 'no' end catch"), [false]);
        // Of two tries, each is held to its own `catch`.
        assert_eq!(sure("begin try update t set a = 1 output inserted.a end try begin catch print 'no' end catch begin try print 'x' end try begin catch throw; end catch"), [false]);
        // SQL Server takes a `throw` for the transaction's or the column's name where no `;` is before it.
        for (catch, raises) in [
            ("throw", true),
            ("throw 50000, 'no', 1", true),
            ("rollback transaction throw;", false),
            ("if error_number() <> 2627 throw;", false),
            ("if @@trancount > 0 rollback tran; throw;", true),
            ("insert into log (msg) select error_message() throw;", false),
            ("select @n = count(*) from log throw;", false),
            ("print 'no'; throw", true),
            ("raiserror('no', 16, 1);", true),
            ("raiserror('no', 10, 1);", false),
            ("declare @s int = error_severity(); raiserror('no', @s, 1);", false),
            ("while @@trancount > 0 rollback; throw;", true),
        ] {
            assert_eq!(sure(&format!("begin try update t set a = 1 output inserted.a end try begin catch {catch} end catch")), [raises], "{catch}");
        }
        // Anywhere else it is a name like any other.
        assert_eq!(results("select 1 as throw;")[0].0, "SELECT 1 AS throw");
        assert_eq!(results("select throw from throw where throw = 1;")[0].0, "SELECT throw FROM throw WHERE throw = 1");
        // A loop of one statement ends before the `try` after it.
        let nested = "begin try while @n < 3 set @n = @n + 1 begin try insert into log (n) values (@n) end try begin catch print 'no' end catch; update t set a = 1 output inserted.a end try begin catch print 'no' end catch";
        assert_eq!(sure(nested), [false]);
        assert_eq!(sure("while @n < 3 set @n = @n + 1 begin try update t set a = 1 output inserted.a end try begin catch throw; end catch"), [true]);
        assert_eq!(sure("begin try print 'x' end try begin catch print 'no' end catch; select 1 as a"), [true]);
        // An option the rules rest on, turned off, stops them reading the statement.
        assert_eq!(results("set ansi_warnings off; select n + 1 as m from t")[0].2, false);
        assert_eq!(results("set ansi_defaults off; select max(n) as m from t where n = @p having count(*) > 0")[0].2, false);
        assert_eq!(results("set nocount on; set ansi_padding, ANSI_NULLS off; select n from t where n = @p")[0].2, false);
        // A variable's text names no option, nor does an option turned on.
        assert_eq!(results("declare @msg nvarchar(100); set @msg = N'set ansi_defaults off'; select n + 1 as m from t")[0].2, true);
        assert_eq!(results("set ansi_warnings on; set statistics io on; select n + 1 as m from t")[0].2, true);
        // So does a statement the engine does not follow, as a `use` of another database.
        assert_eq!(results("use otherdb; select n + 1 as m from dbo.t where id = @id")[0].2, false);
        assert_eq!(results("select n + 1 as m from dbo.t where id = @id; use otherdb")[0].2, true);
        // A write with an output, and a procedure.
        assert_eq!(results("update t set a = 1 output inserted.a where id = @p_1").len(), 1);
        assert_eq!(results("exec dbo.find @id = @p_1")[0].2, false);
        // Two statements that make rows, with or without a `;` between them, are two result sets a
        // run; one in each branch of an `if` is one; one in a loop may be many.
        let per_run = |sql: &str| read(&parse(sql).unwrap()).per_run;
        assert_eq!(per_run("select 1 as a select 2 as b"), 2);
        assert_eq!(per_run("if @f = 1 select 1 as a else select 2 as a"), 1);
        assert_eq!(per_run("declare @i int = 0; while @i < 3 begin set @i = @i + 1; select @i as i end"), 2);
        assert_eq!(per_run("insert into t (a) values (1); update t set a = 2"), 0);
        // `select @n = 1` assigns a variable, where `[@n]` is an alias like any other.
        assert_eq!(per_run("select @n = 1; select 3 as other"), 1);
        assert_eq!(per_run("select 1 as [@result] union all select 2; select 3 as other"), 2);
    }

    #[test]
    fn reads_a_compound_assignment_as_the_value_it_gives() {
        let read = |sql: &str| parse(sql).unwrap_or_else(|| panic!("{sql} is not read")).iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
        assert_eq!(
            read("update t set a += 1, t.[b] *= @p + 2 , c -= case when a > 1 then 2 else 3 end, d |= 4 output inserted.a from t where id = 1"),
            "UPDATE t SET a = a + (1), t.[b] = t.[b] * (@p + 2), c = c - (CASE WHEN a > 1 THEN 2 ELSE 3 END), d = d | (4) OUTPUT inserted.a FROM t WHERE id = 1"
        );
        // sqlparser writes `select @n = 1` as `SELECT 1 AS @n`.
        assert_eq!(read("declare @n int = 1 set @n += 2 select @n /= a from t select @n as n"), "DECLARE @n INT = 1; SET @n = @n + (2); SELECT @n / (a) AS @n FROM t; SELECT @n AS n");
        assert_eq!(read("merge t using s on t.id = s.id when matched then update set a %= s.a, t.b ^= 1;"), "MERGE t USING s ON t.id = s.id WHEN MATCHED THEN UPDATE SET a = a % (s.a), t.b = t.b ^ (1)");
        // A comparison and a string that look like one are as they were.
        assert_eq!(read("select a from t where a>=1 and b = '*='"), "SELECT a FROM t WHERE a >= 1 AND b = '*='");
    }

    #[test]
    fn reads_every_form_of_a_write() {
        let read = |sql: &str| parse(sql).unwrap_or_else(|| panic!("{sql} is not read")).iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
        for (sql, plain) in [
            ("delete o where id = 1", "DELETE FROM o WHERE id = 1"),
            ("delete top (1) from dbo.o output deleted.id where id > @p_1", "DELETE FROM dbo.o OUTPUT deleted.id WHERE id > @p_1"),
            ("DELETE TOP (@p_1) PERCENT o", "DELETE FROM o"),
            ("delete x from o x join c on c.id = x.id", "DELETE x FROM o x JOIN c ON c.id = x.id"),
            ("delete x output deleted.id, c.n from o x inner join c with (nolock) on c.id = x.id where c.n = (select max(n) from c)", "DELETE x FROM o x INNER JOIN c WITH (nolock) ON c.id = x.id OUTPUT deleted.id, c.n WHERE c.n = (SELECT max(n) FROM c)"),
            ("delete from o with (rowlock) output deleted.id into @gone (id) from o join c on c.id = o.id select id from @gone", "DELETE o FROM o JOIN c ON c.id = o.id OUTPUT deleted.id INTO @gone(id); SELECT id FROM @gone"),
            ("with q as (select id from o) delete q where id = 1", "WITH q AS (SELECT id FROM o) DELETE FROM q WHERE id = 1"),
            ("set nocount on delete top (1) from o where id = 1", "SET nocount on; DELETE FROM o WHERE id = 1"),
            ("delete x output case when deleted.id > 0 then (case id when 1 then 2 end) else 0 end as n from o x join c on c.id = case when x.id = 1 then 1 else 2 end where x.id = 3", "DELETE x FROM o x JOIN c ON c.id = CASE WHEN x.id = 1 THEN 1 ELSE 2 END OUTPUT CASE WHEN deleted.id > 0 THEN (CASE id WHEN 1 THEN 2 END) ELSE 0 END AS n WHERE x.id = 3"),
            ("update top (5) o set a = 1 where a = 2", "UPDATE o SET a = 1 WHERE a = 2"),
            ("insert into o with (tablockx) (a) values (1) delete o", "INSERT INTO o (a) VALUES (1); DELETE FROM o"),
            ("merge into o with (holdlock, rowlock) as t using c on t.id = c.id when matched then delete when not matched then insert (id) values (c.id);", "MERGE INTO o AS t USING c ON t.id = c.id WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN INSERT (id) VALUES (c.id)"),
        ] {
            assert_eq!(read(sql), plain, "{sql}");
        }
        // A TOP may read a table of its own, and with one an INSERT may write no row.
        assert!(parse("delete top ((select max(n) from c)) from o").is_none());
        assert!(parse("insert top (@p_1) into o (a) select a from c").is_none());
    }

    #[test]
    fn reads_t_sql_without_semicolons() {
        // A block's statements, with no `;` between them or before its `end`.
        assert_eq!(results("if @f = 1\nbegin\n  declare @n int = 1\n  select id from orders where id = @n\nend"), [("SELECT id FROM orders WHERE id = @n".to_string(), false, true)]);
        // A `return` with no value, then a statement.
        assert_eq!(results("if @f = 1 return\nselect id from orders"), [("SELECT id FROM orders".to_string(), false, true)]);
        // A `while` without `begin` loops over one statement; the next is after the loop.
        let statements = parse("declare @n int = 0\nwhile @n < @upto set @n = @n + 1\nselect @n as n").unwrap();
        let looped = read(&statements);
        assert_eq!((looped.per_run, looped.results[0].sure), (1, true));
        // Each variable of a `declare` list is declared on its own, as T-SQL reads the prelude.
        let statements = parse("declare @a int = 1, @b nvarchar(10) = N'x'\ndeclare @t table (id int)\nselect @a as a, @b as b").unwrap();
        assert_eq!(read_prelude(&statements), "DECLARE @a INT = 1;\nDECLARE @b NVARCHAR(10) = N'x';\nDECLARE @t TABLE(id INT);\n");
        assert_eq!(read(&statements).results[0].variables, [("@a".to_string(), "int".to_string()), ("@b".to_string(), "nvarchar".to_string())]);
        // A `float` of at most 24 bits is declared a `real`, and any wider a `float`.
        let statements = parse("declare @r float(24) = 1, @f float(25) = 1, @q [real] = 1, @d double precision = 1\nselect @r as r").unwrap();
        let types: Vec<String> = read(&statements).results[0].variables.iter().map(|(_, ty)| ty.clone()).collect();
        assert_eq!(types, ["real", "float", "real", "float"]);
        // A word that only looks like `return`, and a `case … end` in a block.
        assert!(parse("select [return] from t").is_some());
        assert_eq!(per_run_of("while @i < 3 begin set @i = case when @i > 1 then 3 else @i + 1 end select @i as i end"), 2);
    }

    #[test]
    fn openjson_keeps_a_variable_path_in_the_probe() {
        let sql = "select j.value from openjson(concat(@a, @b), /* path */ @path) j";
        let printed = parse(sql).unwrap()[0].to_string();
        assert!(printed.to_ascii_lowercase().contains("openjson(concat(@a, @b), @path)"), "{printed}");
        assert_eq!(parse(&printed).unwrap()[0].to_string(), printed);
    }

    #[test]
    fn reads_a_statement_after_a_select_item_or_a_table_on_its_own_line() {
        let kinds = |sql: &str| parse(sql).unwrap().iter().map(|s| s.to_string().split(' ').next().unwrap_or_default().to_string()).collect::<Vec<_>>();
        assert_eq!(kinds("select @a = 1\nset @b = 2"), ["SELECT", "SET"]);
        assert_eq!(kinds("select 1 as a\nbegin tran\ncommit"), ["SELECT", "BEGIN", "COMMIT"]);
        assert_eq!(kinds("select * from t\nbegin transaction\nrollback"), ["SELECT", "BEGIN", "ROLLBACK"]);
        // An UPDATE's SET on its own line is still its own.
        assert_eq!(kinds("update t\nset a = 1"), ["UPDATE"]);
        // A one-word statement on its own line, as the server reads it.
        assert_eq!(kinds("select 1 as a\nreturn"), ["SELECT", "RETURN"]);
        assert_eq!(kinds("select * from t\nreturn"), ["SELECT", "RETURN"]);
        // Everything else reads as the SQL Server dialect reads it.
        for sql in [
            "select top (5) [id], t.[name] n from dbo.t with (nolock) where x = N'a' and y = $5 order by id offset 1 rows",
            "select top 10 percent with ties name collate Latin1_General_BIN2 as n, row_number() over (order by id) as r from t a cross apply string_split(a.tags, ',') s outer apply (select 1 as one) o",
            "select p.[1] from (select k, v from t) s pivot (max(v) for k in ([1], [2])) p",
            "select id from t for system_time as of '2024-01-01' h where id = 1",
            "select [key], [user], [file] from t [order]",
            "if @f = 1 begin select 1 as a; end else select 2 as b",
            "declare @t table (id int not null primary key); insert into @t (id) output inserted.id select id from t",
            "merge t using s on t.id = s.id when matched then update set a = s.a output inserted.id;",
            "exec dbo.p @a = 1, @b = N'x'",
        ] {
            let ours = format!("{:?}", parse(sql));
            let mut options = ParserOptions::new();
            options.require_semicolon_stmt_delimiter = false;
            let theirs = format!("{:?}", Parser::new(&MsSqlDialect {}).with_options(options).try_with_sql(sql).unwrap().parse_statements().ok());
            assert_eq!(ours, theirs, "{sql}");
        }
    }

    #[test]
    fn a_carriage_return_ends_a_line_comment() {
        // As SQL Server reads it: the statement after a lone carriage return is one of its own.
        let kinds = |sql: &str| parse(sql).unwrap().iter().map(|s| s.to_string().split(' ').next().unwrap_or_default().to_string()).collect::<Vec<_>>();
        assert_eq!(kinds("select id from t -- one row\rdelete from t where id = 1"), ["SELECT", "DELETE"]);
        assert_eq!(text("select 1 as a -- x\r\nselect 2 as b"), "select 1 as a -- x\r\nselect 2 as b");
        // In a string, a name or a block comment, a carriage return is the text's own.
        for sql in ["select 'a\rb' as x", "select 1 as [a\rb]", "select 1 as a /* x\r */"] {
            assert_eq!(text(sql), sql);
        }
    }

    #[test]
    fn a_reserved_word_without_as_is_never_an_alias() {
        // After a select item or a table, a reserved word starts a statement of its own, or the batch
        // is one the parser does not read: never one statement that takes it as an alias.
        assert!(RESERVED.windows(2).all(|w| w[0] < w[1]));
        for word in RESERVED.iter().flat_map(|w| [w.to_string(), w.to_ascii_lowercase()]) {
            for sql in [format!("select 1 {word}"), format!("select * from t {word}"), format!("select 1 as a\n{word}")] {
                assert!(parse(&sql).is_none_or(|s| s.len() > 1), "{sql}: {:?}", parse(&sql));
            }
        }
    }

    fn read_prelude(statements: &[Statement]) -> String {
        read(statements).results[0].prelude.clone()
    }

    fn per_run_of(sql: &str) -> usize {
        read(&parse(sql).unwrap()).per_run
    }
}
