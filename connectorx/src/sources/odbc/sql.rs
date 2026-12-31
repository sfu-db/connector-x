//! Opaque ODBC query wrappers. Keep the vendor's original text and quote rules.
#[cfg(test)]
use crate::sql::CXQuery;
use crate::{
    errors::{ConnectorXError, Result},
    sql::{bounds_condition, number},
};
use sqlparser::ast::BinaryOperator;

fn unsupported() -> ConnectorXError {
    ConnectorXError::SqlQueryNotSupported(
        "ODBC cannot safely wrap this query or partition identifier".into(),
    )
}

// Token offsets, not a reprinted AST. A quoted token must never become a keyword.
// Also returns where the statement ends, without a semicolon and anything after it.
fn words(sql: &str) -> Result<(Vec<(usize, &str)>, usize)> {
    let b = sql.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    let mut tokens = Vec::new();
    let mut end = None;
    while i < b.len() {
        let start = i;
        let c = b[i];
        i += 1;
        match c {
            c if c.is_ascii_whitespace() => continue,
            b'-' if b.get(i) == Some(&b'-') => {
                // MySQL and MariaDB can read `1--1` as arithmetic. Skipping
                // to the newline could conceal the start of another statement.
                if b.get(i + 1).is_some_and(|c| !c.is_ascii_whitespace()) {
                    return Err(unsupported());
                }
                while i < b.len() && !matches!(b[i], b'\r' | b'\n') {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i) == Some(&b'*') => {
                i += 1;
                let end = sql[i..].find("*/").ok_or_else(unsupported)?;
                let comment = &sql[i..i + end];
                // MySQL and MariaDB executable comments can contain SQL.
                if comment.contains("/*") || comment.starts_with('!') || comment.starts_with("M!") {
                    return Err(unsupported());
                }
                i += end + 2;
                continue;
            }
            _ if end.is_some() => return Err(unsupported()),
            b';' => {
                end = Some(start);
                continue;
            }
            b'\'' | b'"' | b'[' | b'`' => {
                let close = if c == b'[' { b']' } else { c };
                loop {
                    let next = *b.get(i).ok_or_else(unsupported)?;
                    i += 1;
                    if next == b'\\' {
                        return Err(unsupported());
                    }
                    if next == close {
                        if b.get(i) != Some(&close) {
                            break;
                        }
                        i += 1;
                    }
                }
                // Not a quoted name in every dialect: PostgreSQL has nested subscripts, a[b[1]].
                let name = &sql[start + 1..i - 1];
                if matches!(c, b'[' | b'`')
                    && ["[", "'", "\"", "--", "/*"]
                        .iter()
                        .any(|s| name.contains(s))
                {
                    return Err(unsupported());
                }
            }
            b'(' => {
                if depth == 0 {
                    tokens.push((start, "("));
                }
                depth += 1;
                continue;
            }
            b')' => depth = depth.checked_sub(1).ok_or_else(unsupported)?,
            b'$' | b'\\' => return Err(unsupported()),
            c if c.is_ascii_alphanumeric() || c == b'_' => {
                while i < b.len()
                    && (b[i].is_ascii_alphanumeric()
                        || b[i] == b'_'
                        || (b[i] == b'$' && !c.is_ascii_digit()))
                {
                    i += 1;
                }
                // A SELECT can have a data-modifying CTE. Look at every
                // nesting level before repeating it for bounds or partitions.
                let word = &sql[start..i];
                if ["insert", "update", "delete", "merge", "into"]
                    .iter()
                    .any(|keyword| word.eq_ignore_ascii_case(keyword))
                {
                    return Err(unsupported());
                }
            }
            _ => {
                i = start
                    + sql[start..]
                        .chars()
                        .next()
                        .ok_or_else(unsupported)?
                        .len_utf8()
            }
        }
        if depth == 0 {
            tokens.push((start, &sql[start..i]));
        }
    }
    if depth != 0 || tokens.is_empty() {
        return Err(unsupported());
    }
    Ok((tokens, end.unwrap_or(sql.len())))
}

fn identifier(col: &str) -> Result<()> {
    let mut chars = col.bytes();
    if !chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return Err(unsupported());
    }
    Ok(())
}

fn split(sql: &str) -> Result<(&str, &str)> {
    // The scanner skips quoted values and comments, which can contain NUL too.
    if sql.contains('\0') {
        return Err(unsupported());
    }
    let sql = sql.trim();
    let (tokens, end) = words(sql)?;
    let is = |i: usize, k: &str| {
        tokens
            .get(i)
            .is_some_and(|(_, w)| w.eq_ignore_ascii_case(k))
    };
    let first = if is(0, "with") {
        (1..tokens.len())
            .find(|&i| is(i, "select"))
            .ok_or_else(unsupported)?
    } else {
        0
    };
    if !is(first, "select") {
        return Err(unsupported());
    }
    for i in first..tokens.len() {
        if (is(i, "select")
            && i != first
            && !["all", "union", "distinct", "except", "intersect", "minus"]
                .iter()
                .any(|k| is(i - 1, k)))
            || is(i, "top")
            || is(i, "for")
            || (is(i, "with") && !is(i + 1, "("))
            || is(i, "option")
            || (is(i, "at") && is(i + 1, "isolation"))
        {
            return Err(unsupported());
        }
    }
    let start = tokens[first].0;
    Ok(sql[..end].split_at(start))
}

fn wrap(sql: &str, projection: &str, alias: &str, filter: &str) -> Result<String> {
    let (prefix, body) = split(sql)?;
    Ok(format!(
        "{prefix}SELECT {projection} FROM (\n{body}\n) {alias}{filter}"
    ))
}

#[cfg(test)]
fn count_query(query: &CXQuery) -> Result<CXQuery> {
    Ok(CXQuery::Wrapped(wrap(
        query.as_str(),
        "count(*)",
        "CXTMPTAB_COUNT",
        "",
    )?))
}

pub(crate) fn get_partition_range_query(sql: &str, col: &str) -> Result<String> {
    identifier(col)?;
    wrap(
        sql,
        &format!("min(CXTMPTAB_RANGE.{col}), max(CXTMPTAB_RANGE.{col})"),
        "CXTMPTAB_RANGE",
        "",
    )
}

pub(crate) fn single_col_partition_query(
    sql: &str,
    col: &str,
    lower: Option<i64>,
    upper: Option<i64>,
) -> Result<String> {
    identifier(col)?;
    let alias = "CXTMPTAB_PART";
    let predicate = bounds_condition(
        alias,
        col,
        lower.map(number).as_ref(),
        upper.map(number).as_ref(),
        &BinaryOperator::Lt,
    );
    let filter = predicate.map(|p| format!(" WHERE {p}")).unwrap_or_default();
    wrap(sql, "*", alias, &filter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_cte_hints_and_the_original_query_text() {
        let prefix = "/*+ hint */ WITH q AS (SELECT 'WITH UR' AS x FROM t) ";
        let body = "select 'top 5' as x, id from q -- tail";
        let sql = format!("{prefix}{body}");
        for result in [
            count_query(&CXQuery::naked(&sql)).unwrap().to_string(),
            get_partition_range_query(&sql, "id").unwrap(),
            single_col_partition_query(&sql, "id", Some(-2), Some(3)).unwrap(),
        ] {
            assert!(result.starts_with(prefix));
            assert!(result.contains(&format!("{body}\n)")));
        }
    }

    #[test]
    fn never_repeat_writes_in_a_cte_when_looking_up_bounds_or_partitions() {
        for sql in [
            "WITH d AS (DELETE FROM t RETURNING id) SELECT id FROM d",
            "with i as (insert into t values (1) returning id) select id from i",
            "with u as (UpDaTe t set n = 3 returning id) select id from u",
            "with d as (select id from final table (merge into t using u)) select id from d",
        ] {
            assert!(count_query(&CXQuery::naked(sql)).is_err());
            assert!(get_partition_range_query(sql, "id").is_err());
            assert!(single_col_partition_query(sql, "id", None, Some(10)).is_err());
        }
        let read =
            "with q as (select 'delete' as \"update\", id from t /* insert */) select id from q";
        assert!(get_partition_range_query(read, "id").is_ok());
    }

    #[test]
    fn rejects_unproven_rewrites() {
        for bad in [
            "select top 3 * from t",
            "select * from t; delete from t",
            "select '",
            "select (1",
            "select 1 /*",
            "select 1 for update",
            "select 1 select 2",
            "select * from t with ur",
            "select 'a\0b' as value",
            "select 1; -- \0",
        ] {
            assert!(count_query(&CXQuery::naked(bad)).is_err(), "{bad}");
        }
        assert!(single_col_partition_query("select 1", "id) or 1=1 --", Some(0), Some(1)).is_err());
    }

    #[test]
    fn only_wrap_unambiguous_comments() {
        for sql in [
            "select id from t /*! FOR UPDATE */",
            "select id from t /*M!100000 FOR UPDATE */",
            "select id from t; /*M! SELECT 2 */",
            "select 1--1 as id; select 2",
        ] {
            assert!(count_query(&CXQuery::naked(sql)).is_err(), "{sql}");
            assert!(get_partition_range_query(sql, "id").is_err(), "{sql}");
            assert!(
                single_col_partition_query(sql, "id", Some(1), None).is_err(),
                "{sql}"
            );
        }
        let sql = "select '/*M! text */' as x, id from t -- ordinary comment";
        assert!(get_partition_range_query(sql, "id").unwrap().contains(sql));
    }

    #[test]
    fn brackets_and_backticks_cannot_hide_a_write() {
        // PostgreSQL reads these as subscripts and operators, not as quoted names.
        let write = "d AS (DELETE FROM t RETURNING id";
        for sql in [
            format!(
                "WITH x AS (SELECT a[b[1]] AS c FROM s), {write}, arr[1] AS z) SELECT id FROM d"
            ),
            format!("WITH x AS (SELECT a[1 /* ]' */] FROM s), {write}) SELECT id, '' FROM d"),
            format!("WITH x AS (SELECT a[1 --]'\n] FROM s), {write}) SELECT id, '' FROM d"),
            format!("WITH x AS (SELECT a['`'] FROM s), {write}) SELECT id, '`' FROM d"),
        ] {
            assert!(get_partition_range_query(&sql, "id").is_err(), "{sql}");
        }
        assert!(get_partition_range_query("select [order id] as id, a[1] from t", "id").is_ok());
    }

    #[test]
    fn accepts_common_vendor_syntax() {
        for (sql, body) in [
            (
                "select id from t with (nolock)",
                "select id from t with (nolock)",
            ),
            ("select id from t; -- done", "select id from t"),
            ("select id from t ; /* done */ ", "select id from t "),
            ("select id from v$session", "select id from v$session"),
            (
                "select id from a minus select id from b",
                "select id from a minus select id from b",
            ),
        ] {
            // Oracle does not allow AS before the alias of a table.
            assert_eq!(
                count_query(&CXQuery::naked(sql)).unwrap().to_string(),
                format!("SELECT count(*) FROM (\n{body}\n) CXTMPTAB_COUNT")
            );
        }
        for sql in [
            "select 1; select 2",
            "select 1;;",
            "select (1;)",
            "select 1$$a$$",
        ] {
            assert!(count_query(&CXQuery::naked(sql)).is_err(), "{sql}");
        }
        assert!(
            single_col_partition_query("select id from t", "id", None, None)
                .unwrap()
                .ends_with(") CXTMPTAB_PART")
        );
    }

    #[test]
    fn open_edges_keep_exactly_one_predicate() {
        let q = "SELECT id FROM t";
        let first = single_col_partition_query(q, "id", None, Some(3)).unwrap();
        let last = single_col_partition_query(q, "id", Some(3), None).unwrap();
        assert!(first.ends_with(" WHERE CXTMPTAB_PART.id < 3"));
        assert!(last.ends_with(" WHERE 3 <= CXTMPTAB_PART.id"));
    }
}
