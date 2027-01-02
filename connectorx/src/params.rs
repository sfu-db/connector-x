//! Query parameters: put values into a query without the risk of SQL injection (#208).
//!
//! ConnectorX writes each value into the query as a literal instead of sending it separately:
//! Postgres's `COPY`, which the default protocol reads with, takes no parameters, and every
//! source rewrites the query (to count, partition or describe it) before running it.
//!
//! What makes the literals safe is that a string never brings a quote or a backslash into the
//! query. Text with either is written in a form without them (`replace('it~s', '~', chr(39))`, or
//! hexadecimal), so the result doesn't depend on how a server, or the SQL parser behind the
//! rewrites, reads escapes.

use crate::errors::ConnectorXError;
use crate::source_router::SourceType;
use crate::sql::byte_offset;
use anyhow::anyhow;
use fehler::{throw, throws};
use sqlparser::dialect::{
    BigQueryDialect, ClickHouseDialect, Dialect, GenericDialect, MsSqlDialect, MySqlDialect,
    OracleDialect, PostgreSqlDialect, SQLiteDialect,
};
use sqlparser::tokenizer::{Token, Tokenizer};

/// A value for a placeholder in a query, see [`bind_params`].
#[derive(Clone, Debug, PartialEq)]
pub enum SqlParam {
    /// SQL `NULL`.
    Null,
    /// A boolean; `1` or `0` where the database has no boolean literals.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A finite floating-point number.
    Float(f64),
    /// Text.
    Text(String),
}

/// Replace the placeholders in `query` with `params`, written as literals for the database `ty`.
///
/// Placeholders are `$1`, `$2`, ... for Postgres, where `?` is an operator, and `?` for the other
/// databases. They are only recognized where a value can stand, not in strings, quoted names or
/// comments. Their number has to match `params`; on Postgres a parameter can be used repeatedly.
///
/// ```
/// use connectorx::params::{bind_params, SqlParam};
/// use connectorx::source_router::SourceType;
///
/// let params = [SqlParam::Int(3), SqlParam::Text("x".into())];
/// let query = bind_params("SELECT * FROM t WHERE a > $1 AND b = $2", &params, &SourceType::Postgres);
/// assert_eq!(query.unwrap(), "SELECT * FROM t WHERE a >  3  AND b =  'x' ");
/// ```
#[throws(ConnectorXError)]
pub fn bind_params(query: &str, params: &[SqlParam], ty: &SourceType) -> String {
    let dialect: &dyn Dialect = match ty {
        SourceType::Postgres => &PostgreSqlDialect {},
        SourceType::SQLite => &SQLiteDialect {},
        SourceType::MySQL => &MySqlDialect {},
        SourceType::MsSQL => &MsSqlDialect {},
        SourceType::Oracle => &OracleDialect {},
        SourceType::BigQuery => &BigQueryDialect {},
        SourceType::Trino => &GenericDialect {},
        SourceType::ClickHouse => &ClickHouseDialect {},
        _ => throw!(anyhow!("query parameters are not supported for {ty:?}")),
    };
    let numbered = matches!(ty, SourceType::Postgres);

    // Whether `\'` ends a string depends on a setting of these servers that isn't known here, and
    // with it, which placeholders are inside strings.
    if matches!(ty, SourceType::Postgres | SourceType::MySQL)
        && (query.contains("\\'") || query.contains("\\\""))
    {
        throw!(anyhow!(
            "a query with parameters cannot contain a backslash before a quote; write the quote \
             twice, or pass the string as a parameter"
        ));
    }

    let tokens = Tokenizer::new(dialect, query)
        .tokenize_with_location()
        .map_err(|e| anyhow!("cannot find the placeholders in the query: {e}"))?;

    let mut bound = String::with_capacity(query.len());
    let mut copied = 0;
    let mut used = vec![false; params.len()];
    let mut count = 0;
    for token in tokens {
        let Token::Placeholder(placeholder) = &token.token else {
            continue;
        };
        let index = match placeholder.strip_prefix('$') {
            Some(number) if numbered => number
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .ok_or_else(|| anyhow!("unsupported placeholder `{placeholder}`; use `$1`"))?,
            None if !numbered && placeholder == "?" => count,
            _ => throw!(anyhow!(
                "unsupported placeholder `{placeholder}`; use {}",
                placeholder_style(numbered)
            )),
        };
        count += 1;
        let param = params.get(index).ok_or_else(|| {
            anyhow!(
                "no parameter for placeholder `{placeholder}` number {}: only {} given",
                index + 1,
                params.len()
            )
        })?;
        used[index] = true;

        let start = byte_offset(query, token.span.start)
            .filter(|start| query[*start..].starts_with(placeholder.as_str()))
            .ok_or_else(|| anyhow!("cannot locate placeholder `{placeholder}` in the query"))?;
        bound.push_str(&query[copied..start]);
        // The spaces keep the literal apart from its neighbours: `E?` must not become an escape
        // string, nor `a-?` with a negative number a comment.
        bound.push(' ');
        bound.push_str(&literal(param, ty)?);
        bound.push(' ');
        copied = start + placeholder.len();
    }
    if let Some(unused) = used.iter().position(|used| !used) {
        throw!(anyhow!(
            "parameter {} is not used: the query has {count} placeholder(s) for {} parameter(s); \
             placeholders are written {}",
            unused + 1,
            params.len(),
            placeholder_style(numbered)
        ));
    }
    bound.push_str(&query[copied..]);
    bound
}

fn placeholder_style(numbered: bool) -> &'static str {
    if numbered {
        "`$1`, `$2`, ..."
    } else {
        "`?`"
    }
}

/// `param` as a literal, or an expression of literals, of the database `ty`.
#[throws(ConnectorXError)]
fn literal(param: &SqlParam, ty: &SourceType) -> String {
    match param {
        SqlParam::Null => "NULL".to_string(),
        SqlParam::Bool(v) => match ty {
            SourceType::MsSQL | SourceType::Oracle | SourceType::SQLite => {
                i32::from(*v).to_string()
            }
            _ => v.to_string().to_uppercase(),
        },
        SqlParam::Int(v) => parenthesize_negative(v.to_string()),
        SqlParam::Float(v) if v.is_finite() => parenthesize_negative(format!("{v:e}")),
        SqlParam::Float(v) => throw!(anyhow!("{v} cannot be a query parameter")),
        SqlParam::Text(v) => text_literal(v, ty)?,
    }
}

/// `-1::int8` is `-(1::int8)` on Postgres.
fn parenthesize_negative(number: String) -> String {
    if number.starts_with('-') {
        format!("({number})")
    } else {
        number
    }
}

#[throws(ConnectorXError)]
fn text_literal(text: &str, ty: &SourceType) -> String {
    if text.contains('\0') {
        throw!(anyhow!("a text parameter cannot contain a NUL character"));
    }
    let special = |c: char| c == '\'' || c == '\\';
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02X}")).collect() };
    match ty {
        // No quotes or backslashes: a plain literal is the same everywhere, except that BigQuery
        // doesn't allow line breaks in one.
        _ if !text.contains(special)
            && !(matches!(ty, SourceType::BigQuery) && text.contains(char::is_control)) =>
        {
            match ty {
                SourceType::MsSQL => format!("N'{text}'"),
                _ => format!("'{text}'"),
            }
        }
        SourceType::BigQuery => format!(
            "SAFE_CONVERT_BYTES_TO_STRING(FROM_HEX('{}'))",
            hex(text.as_bytes())
        ),
        SourceType::ClickHouse => format!("unhex('{}')", hex(text.as_bytes())),
        SourceType::MsSQL => {
            let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            // The longest strings that aren't `MAX`, which SQL Server handles more slowly.
            let (chars, bytes) = if utf16.len() <= 8000 {
                ("4000", "8000")
            } else {
                ("MAX", "MAX")
            };
            let hex = hex(&utf16);
            format!("CONVERT(NVARCHAR({chars}), CONVERT(VARBINARY({bytes}), '{hex}', 2))")
        }
        _ => {
            // Put a character that isn't in the text in place of each special one, and let the
            // database replace it. Unlike concatenating the pieces, this doesn't grow into an
            // expression too deep to parse for a text of many quotes.
            let char_code = |c: char| match ty {
                SourceType::SQLite => format!("char({})", u32::from(c)),
                // Converted to the collation of the other strings, which `_utf8mb4` isn't.
                SourceType::MySQL => format!("_ascii X'{:02X}'", u32::from(c)),
                _ => format!("chr({})", u32::from(c)),
            };
            let mut stand_ins = "~^|#@!%&=+_:"
                .chars()
                .chain('a'..='z')
                .chain('A'..='Z')
                .chain('0'..='9')
                .chain('\u{E000}'..='\u{F8FF}')
                .filter(|c| !text.contains(*c));
            let mut plain = text.to_string();
            let mut calls = vec![];
            for c in ['\'', '\\'] {
                if text.contains(c) {
                    let stand_in = stand_ins.next().ok_or_else(|| {
                        anyhow!("a text parameter has too many different characters")
                    })?;
                    plain = plain.replace(c, &stand_in.to_string());
                    calls.push(format!(", '{stand_in}', {})", char_code(c)));
                }
            }
            format!(
                "{}'{plain}'{}",
                "replace(".repeat(calls.len()),
                calls.concat()
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{bind_params, SqlParam};
    use crate::source_router::SourceType;
    use crate::sql::{count_query, limit0_query, single_col_partition_query, CXQuery};
    use sqlparser::dialect::{
        ClickHouseDialect, Dialect, GenericDialect, MsSqlDialect, MySqlDialect, PostgreSqlDialect,
        SQLiteDialect,
    };
    use sqlparser::tokenizer::{Token, Tokenizer};

    const ALL: [SourceType; 8] = [
        SourceType::Postgres,
        SourceType::SQLite,
        SourceType::MySQL,
        SourceType::MsSQL,
        SourceType::Oracle,
        SourceType::BigQuery,
        SourceType::Trino,
        SourceType::ClickHouse,
    ];

    const HOSTILE: [&str; 9] = [
        "'",
        "''",
        "\\",
        "\\'",
        "' OR 1=1 --",
        "\\' OR 1=1 --",
        "'; DROP TABLE t; --",
        "x' UNION SELECT 1 /*",
        "\\\\'\"`]\n$1 ? */ OR 1=1",
    ];

    fn text(s: &str) -> SqlParam {
        SqlParam::Text(s.to_string())
    }

    fn placeholder(ty: &SourceType) -> &'static str {
        match ty {
            SourceType::Postgres => "$1",
            _ => "?",
        }
    }

    fn error(query: &str, params: &[SqlParam], ty: &SourceType) -> String {
        bind_params(query, params, ty).unwrap_err().to_string()
    }

    #[test]
    fn writes_literals_for_each_database() {
        let bind = |param: SqlParam, ty: &SourceType| {
            bind_params(placeholder(ty), &[param], ty)
                .unwrap()
                .trim()
                .to_string()
        };
        for ty in &ALL {
            assert_eq!(bind(SqlParam::Null, ty), "NULL");
            assert_eq!(bind(SqlParam::Int(i64::MAX), ty), "9223372036854775807");
            assert_eq!(bind(SqlParam::Int(-1), ty), "(-1)");
            assert_eq!(bind(SqlParam::Float(-1.5), ty), "(-1.5e0)");
            assert_eq!(bind(SqlParam::Float(1e300), ty), "1e300");
            let plain = bind(text("añb"), ty);
            assert_eq!(plain.trim_start_matches('N'), "'añb'");
            for v in [f64::NAN, f64::INFINITY] {
                assert!(error(placeholder(ty), &[SqlParam::Float(v)], ty).contains("cannot be"));
            }
            assert!(error(placeholder(ty), &[text("a\0b")], ty).contains("NUL"));
        }
        for (ty, yes, quote) in [
            (
                SourceType::Postgres,
                "TRUE",
                "replace('it~s', '~', chr(39))",
            ),
            (SourceType::SQLite, "1", "replace('it~s', '~', char(39))"),
            (
                SourceType::MySQL,
                "TRUE",
                "replace('it~s', '~', _ascii X'27')",
            ),
            (
                SourceType::MsSQL,
                "1",
                "CONVERT(NVARCHAR(4000), CONVERT(VARBINARY(8000), '6900740027007300', 2))",
            ),
            (SourceType::Oracle, "1", "replace('it~s', '~', chr(39))"),
            (
                SourceType::BigQuery,
                "TRUE",
                "SAFE_CONVERT_BYTES_TO_STRING(FROM_HEX('69742773'))",
            ),
            (SourceType::Trino, "TRUE", "replace('it~s', '~', chr(39))"),
            (SourceType::ClickHouse, "TRUE", "unhex('69742773')"),
        ] {
            assert_eq!(bind(SqlParam::Bool(true), &ty), yes);
            assert_eq!(bind(text("it's"), &ty), quote);
        }
    }

    /// No value adds a quote, backslash or comment of its own, whatever dialect reads the bound
    /// query, and the count, limit and partition rewrites keep it that way.
    #[test]
    fn hostile_text_stays_a_value() {
        let dialects: [&dyn Dialect; 6] = [
            &PostgreSqlDialect {},
            &SQLiteDialect {},
            &MySqlDialect {},
            &MsSqlDialect {},
            &ClickHouseDialect {},
            &GenericDialect {},
        ];
        // The words and numbers outside strings: all that could be injected SQL.
        let words = |sql: &str, dialect: &dyn Dialect| -> Vec<String> {
            Tokenizer::new(dialect, sql)
                .tokenize()
                .unwrap_or_else(|e| panic!("{sql}: {e}"))
                .into_iter()
                .filter(|t| matches!(t, Token::Word(_) | Token::Number(..) | Token::SemiColon))
                .map(|t| t.to_string().to_lowercase())
                .collect()
        };
        for ty in &ALL {
            for value in HOSTILE {
                let query = format!("SELECT id FROM t WHERE a = {} AND b = 2", placeholder(ty));
                let bound = bind_params(&query, &[text(value)], ty).unwrap();
                assert!(!bound.contains('\\'), "{bound}");
                for dialect in dialects {
                    let found = words(&bound, dialect);
                    for injected in ["or", "drop", "union", "1", ";"] {
                        assert!(!found.iter().any(|w| w == injected), "{ty:?}: {bound}");
                    }
                    assert_eq!(found.last().unwrap(), "2", "{ty:?}: {bound}");
                }
                let naked = CXQuery::naked(&bound);
                macro_rules! rewrite {
                    ($dialect:expr) => {
                        [
                            count_query(&naked, &$dialect).unwrap().to_string(),
                            limit0_query(&naked, &$dialect).unwrap().to_string(),
                            single_col_partition_query(&bound, "id", 7, 8, &$dialect).unwrap(),
                        ]
                    };
                }
                let rewritten = match ty {
                    SourceType::Postgres => rewrite!(PostgreSqlDialect {}),
                    SourceType::SQLite => rewrite!(SQLiteDialect {}),
                    SourceType::MySQL => rewrite!(MySqlDialect {}),
                    SourceType::MsSQL => rewrite!(MsSqlDialect {}),
                    SourceType::ClickHouse => rewrite!(ClickHouseDialect {}),
                    _ => rewrite!(GenericDialect {}),
                };
                for sql in &rewritten {
                    for dialect in dialects {
                        let found = words(sql, dialect);
                        for injected in ["or", "drop", "union", "1", ";"] {
                            assert!(!found.iter().any(|w| w == injected), "{ty:?}: {sql}");
                        }
                        assert!(found.iter().any(|w| w == "2"), "{ty:?}: {sql}");
                    }
                }
            }
        }
    }

    #[test]
    fn only_replaces_placeholders_that_are_values() {
        let one = [SqlParam::Int(1)];
        for (query, expected, ty) in [
            (
                "SELECT '?', \"?\" -- ?\nFROM t /* ? */ WHERE é = '\u{1F600}' AND a = ?",
                "SELECT '?', \"?\" -- ?\nFROM t /* ? */ WHERE é = '\u{1F600}' AND a =  1 ",
                SourceType::SQLite,
            ),
            (
                "SELECT '$1', $$ $1 $$, j ? 'k', a[1:2], x::text FROM t WHERE a = $1",
                "SELECT '$1', $$ $1 $$, j ? 'k', a[1:2], x::text FROM t WHERE a =  1 ",
                SourceType::Postgres,
            ),
            (
                "SELECT [a?b], `c` /* /* ? */ ? */ FROM t WHERE a = ?",
                "SELECT [a?b], `c` /* /* ? */ ? */ FROM t WHERE a =  1 ",
                SourceType::MsSQL,
            ),
            (
                "SELECT `a?b` # ?\r\nFROM t WHERE a = ?",
                "SELECT `a?b` # ?\r\nFROM t WHERE a =  1 ",
                SourceType::MySQL,
            ),
        ] {
            assert_eq!(bind_params(query, &one, &ty).unwrap(), expected);
        }
        // Neighbours can't change what the literal means.
        assert_eq!(
            bind_params(
                "SELECT a-?,E?",
                &[SqlParam::Int(-1), text("x")],
                &SourceType::MySQL
            )
            .unwrap(),
            "SELECT a- (-1) ,E 'x' "
        );
        assert_eq!(
            bind_params(
                "SELECT $2, $1, $2",
                &[text("a"), text("$1")],
                &SourceType::Postgres
            )
            .unwrap(),
            "SELECT  '$1' ,  'a' ,  '$1' "
        );
        assert_eq!(
            bind_params("SELECT 1", &[], &SourceType::Oracle).unwrap(),
            "SELECT 1"
        );
    }

    #[test]
    fn stand_ins_are_not_in_the_text() {
        let bind = |s: &str| bind_params("$1", &[text(s)], &SourceType::Postgres).unwrap();
        assert_eq!(
            bind("~^'\\|").trim(),
            "replace(replace('~^#@|', '#', chr(39)), '@', chr(92))"
        );
        // As many quotes as you like stay one call, and rewriting the query still works.
        let bound = format!("SELECT {} AS a", bind(&"'x".repeat(100_000)));
        assert_eq!(bound.matches("chr").count(), 1);
        count_query(&CXQuery::naked(bound), &PostgreSqlDialect {}).unwrap();
        // Long text isn't cut at SQL Server's 4000 characters.
        let long = bind_params("?", &[text(&"'".repeat(4001))], &SourceType::MsSQL).unwrap();
        assert!(long.contains("NVARCHAR(MAX)") && long.contains("VARBINARY(MAX)"));
    }

    #[test]
    fn mismatches_are_errors() {
        let one = [SqlParam::Int(1)];
        for (query, params, ty, message) in [
            ("SELECT ?, ?", &one[..], SourceType::MySQL, "only 1 given"),
            ("SELECT $2", &one, SourceType::Postgres, "only 1 given"),
            ("SELECT 1", &one, SourceType::MySQL, "written `?`"),
            ("SELECT ?", &one, SourceType::Postgres, "written `$1`"),
            ("SELECT '?'", &one, SourceType::SQLite, "is not used"),
            ("SELECT $0", &one, SourceType::Postgres, "unsupported"),
            ("SELECT $1", &one, SourceType::MySQL, "written `?`"),
            ("SELECT ?1", &one, SourceType::SQLite, "unsupported"),
            ("SELECT 'a\\', ?", &one, SourceType::MySQL, "backslash"),
            ("SELECT 'a\\', $1", &one, SourceType::Postgres, "backslash"),
            ("SELECT 'a, ?", &one, SourceType::MsSQL, "cannot find"),
            ("SELECT ?", &one, SourceType::DuckDB, "not supported"),
            ("SELECT ?", &one, SourceType::TDengine, "not supported"),
            #[cfg(feature = "src_odbc")]
            ("SELECT ?", &one, SourceType::Odbc, "not supported"),
        ] {
            let err = error(query, params, &ty);
            assert!(err.contains(message), "{query}: {err}");
        }
    }
}
