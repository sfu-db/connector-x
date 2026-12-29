//! The rewritten queries Oracle needs. It rejects `AS` before a table alias, which the generic
//! helpers in [`crate::sql`] write, so these wrap the query as text instead.

use crate::sql::{bounds_condition, number, CXQuery};
use log::trace;
use sqlparser::ast::BinaryOperator;

/// Oracle's version of [`crate::sql::count_query`].
pub(crate) fn count_query(sql: &CXQuery<String>) -> CXQuery<String> {
    trace!("Incoming oracle query: {}", sql);
    CXQuery::Wrapped(format!(
        "SELECT COUNT(*) FROM ({}) CXTMPTAB_COUNT",
        sql.as_str()
    ))
}

/// Oracle's version of [`crate::sql::limit0_query`].
pub(crate) fn limit0_query(sql: &CXQuery<String>) -> CXQuery<String> {
    trace!("Incoming oracle query: {}", sql);
    CXQuery::Wrapped(format!("SELECT * FROM ({}) WHERE 1=0", sql))
}

/// Oracle's version of [`crate::sql::single_col_partition_query_bounds`].
pub(crate) fn single_col_partition_query_bounds(
    sql: &str,
    col: &str,
    lower: Option<i64>,
    upper: Option<i64>,
) -> String {
    trace!("Incoming oracle query: {}", sql);
    match bounds_condition(
        "CXTMPTAB_PART",
        col,
        lower.map(number).as_ref(),
        upper.map(number).as_ref(),
        &BinaryOperator::Lt,
    ) {
        Some(cond) => format!("SELECT * FROM ({}) CXTMPTAB_PART WHERE {}", sql, cond),
        None => format!("SELECT * FROM ({}) CXTMPTAB_PART", sql),
    }
}

/// Oracle's version of [`crate::sql::get_partition_range_query`].
pub(crate) fn get_partition_range_query(sql: &str, col: &str) -> String {
    trace!("Incoming oracle query: {}", sql);
    format!(
        "SELECT MIN(CXTMPTAB_RANGE.{col}) as min, MAX(CXTMPTAB_RANGE.{col}) as max FROM ({sql}) CXTMPTAB_RANGE"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const HINTED: &str = "SELECT /*+ FULL(t) */ a FROM t ORDER BY a";

    #[test]
    fn count_query_has_no_as_before_the_alias() {
        for (query, expected) in [
            (
                CXQuery::naked("SELECT * FROM t"),
                "SELECT COUNT(*) FROM (SELECT * FROM t) CXTMPTAB_COUNT",
            ),
            (
                CXQuery::Wrapped(HINTED.to_string()),
                "SELECT COUNT(*) FROM (SELECT /*+ FULL(t) */ a FROM t ORDER BY a) CXTMPTAB_COUNT",
            ),
        ] {
            assert_eq!(count_query(&query).to_string(), expected);
        }
    }

    #[test]
    fn limit0_query_selects_no_rows() {
        assert_eq!(
            limit0_query(&CXQuery::naked("SELECT * FROM t")).to_string(),
            "SELECT * FROM (SELECT * FROM t) WHERE 1=0"
        );
    }

    #[test]
    fn partition_query_has_no_as_before_the_alias() {
        for (lower, upper, expected) in [
            (
                Some(-5),
                Some(10),
                "SELECT * FROM (SELECT /*+ FULL(t) */ a FROM t ORDER BY a) CXTMPTAB_PART \
                 WHERE -5 <= CXTMPTAB_PART.a AND CXTMPTAB_PART.a < 10",
            ),
            (
                Some(1),
                None,
                "SELECT * FROM (SELECT /*+ FULL(t) */ a FROM t ORDER BY a) CXTMPTAB_PART \
                 WHERE 1 <= CXTMPTAB_PART.a",
            ),
            (
                None,
                Some(10),
                "SELECT * FROM (SELECT /*+ FULL(t) */ a FROM t ORDER BY a) CXTMPTAB_PART \
                 WHERE CXTMPTAB_PART.a < 10",
            ),
            (
                None,
                None,
                "SELECT * FROM (SELECT /*+ FULL(t) */ a FROM t ORDER BY a) CXTMPTAB_PART",
            ),
        ] {
            assert_eq!(
                single_col_partition_query_bounds(HINTED, "a", lower, upper),
                expected
            );
        }
    }

    #[test]
    fn partition_range_query_has_no_as_before_the_alias() {
        assert_eq!(
            get_partition_range_query(HINTED, "a"),
            "SELECT MIN(CXTMPTAB_RANGE.a) as min, MAX(CXTMPTAB_RANGE.a) as max \
             FROM (SELECT /*+ FULL(t) */ a FROM t ORDER BY a) CXTMPTAB_RANGE"
        );
    }
}
