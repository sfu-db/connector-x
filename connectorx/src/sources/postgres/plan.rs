//! Postgres partition planning that needs no database round trip: recognising a plain table
//! scan, splitting it by `ctid` page ranges (#1235), and placing split points from `pg_stats`
//! (#1239). `crate::partition` runs the catalog queries and calls these.

use sqlparser::ast::{
    BinaryOperator, Expr, GroupByExpr, Ident, ObjectNamePart, Query, SelectItem,
    SelectItemQualifiedWildcardKind, SetExpr, Statement, TableFactor,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

/// Built-in aggregate functions. A query that calls one returns one row per group, so its rows
/// can't be split by the pages they come from.
const AGGREGATES: &[&str] = &[
    "any_value",
    "array_agg",
    "avg",
    "bit_and",
    "bit_or",
    "bit_xor",
    "bool_and",
    "bool_or",
    "corr",
    "count",
    "covar_pop",
    "covar_samp",
    "cume_dist",
    "dense_rank",
    "every",
    "json_agg",
    "json_object_agg",
    "jsonb_agg",
    "jsonb_object_agg",
    "max",
    "min",
    "mode",
    "percent_rank",
    "percentile_cont",
    "percentile_disc",
    "range_agg",
    "range_intersect_agg",
    "rank",
    "regr_avgx",
    "regr_avgy",
    "regr_count",
    "regr_intercept",
    "regr_r2",
    "regr_slope",
    "regr_sxx",
    "regr_sxy",
    "regr_syy",
    "stddev",
    "stddev_pop",
    "stddev_samp",
    "string_agg",
    "sum",
    "var_pop",
    "var_samp",
    "variance",
    "xmlagg",
];

/// True when `text` (lower case) calls one of [`AGGREGATES`] or a window function.
fn calls_aggregate(text: &str) -> bool {
    if text.contains(" over (") || text.contains("within group") {
        return true;
    }
    AGGREGATES.iter().any(|name| {
        let call = format!("{name}(");
        text.match_indices(&call).any(|(i, _)| {
            // A whole word: `count(` but not `account(`.
            text[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        })
    })
}

/// How Postgres names an identifier: unquoted ones are folded to lower case.
fn normalize(ident: &Ident) -> String {
    match ident.quote_style {
        Some(_) => ident.value.clone(),
        None => ident.value.to_lowercase(),
    }
}

/// A query that reads one table row by row: `SELECT <columns> FROM <table> [alias] [WHERE ...]
/// [ORDER BY ...]`, with no joins, CTEs, set operations, `DISTINCT`, `GROUP BY`, aggregates,
/// window functions, `LIMIT` or `OFFSET`. Each of its result rows comes from exactly one table
/// row, so restricting the table to a range of pages restricts the result the same way, and the
/// table's statistics describe its columns.
#[derive(Debug, Clone)]
pub struct PlainTableScan {
    query: Query,
    /// The table name as written, e.g. `public."Orders"`: what `to_regclass` expects.
    pub table: String,
    /// What system columns are qualified with: the alias, or else the table name.
    qualifier: Vec<Ident>,
}

impl PlainTableScan {
    /// Recognise `sql` as a plain table scan, or return `None`.
    pub fn parse(sql: &str) -> Option<Self> {
        let mut ast = Parser::parse_sql(&PostgreSqlDialect {}, sql).ok()?;
        if ast.len() != 1 {
            return None;
        }
        let Statement::Query(query) = ast.remove(0) else {
            return None;
        };
        let query = *query;
        if query.with.is_some()
            || query.limit_clause.is_some()
            || query.fetch.is_some()
            || !query.locks.is_empty()
            || query.for_clause.is_some()
            || query.settings.is_some()
            || query.format_clause.is_some()
            || !query.pipe_operators.is_empty()
        {
            return None;
        }
        let SetExpr::Select(select) = query.body.as_ref() else {
            return None;
        };
        let no_group_by = matches!(&select.group_by, GroupByExpr::Expressions(e, m) if e.is_empty() && m.is_empty());
        if select.distinct.is_some()
            || select.top.is_some()
            || select.into.is_some()
            || select.from.len() != 1
            || !select.from[0].joins.is_empty()
            || !select.lateral_views.is_empty()
            || select.prewhere.is_some()
            || !select.connect_by.is_empty()
            || !no_group_by
            || select.having.is_some()
            || !select.named_window.is_empty()
            || select.qualify.is_some()
            || !select.cluster_by.is_empty()
            || !select.distribute_by.is_empty()
            || !select.sort_by.is_empty()
            || select.value_table_mode.is_some()
        {
            return None;
        }
        if select
            .projection
            .iter()
            .any(|item| calls_aggregate(&item.to_string().to_lowercase()))
        {
            return None;
        }
        let TableFactor::Table {
            name,
            alias,
            args: None,
            with_hints,
            version: None,
            with_ordinality: false,
            partitions,
            json_path: None,
            sample: None,
            index_directives,
            ..
        } = &select.from[0].relation
        else {
            return None;
        };
        if !with_hints.is_empty() || !partitions.is_empty() || !index_directives.is_empty() {
            return None;
        }
        let parts: Option<Vec<Ident>> = name
            .0
            .iter()
            .map(|part| match part {
                ObjectNamePart::Identifier(ident) => Some(ident.clone()),
                ObjectNamePart::Function(_) => None,
            })
            .collect();
        let parts = parts?;
        if alias.as_ref().is_some_and(|a| !a.columns.is_empty()) {
            // `FROM t AS x (a, b)` renames columns; leave it to value-range partitioning.
            return None;
        }
        let qualifier = match alias {
            Some(alias) => vec![alias.name.clone()],
            None => parts,
        };
        Some(Self {
            table: name.to_string(),
            qualifier,
            query,
        })
    }

    fn select(&self) -> &sqlparser::ast::Select {
        match self.query.body.as_ref() {
            SetExpr::Select(select) => select,
            _ => unreachable!("checked in parse"),
        }
    }

    /// The table column behind result column `col` (as `partition_on` names it: an unquoted
    /// identifier, so compared in lower case), or `None` when it is computed.
    pub fn source_column(&self, col: &str) -> Option<String> {
        let col = col.to_lowercase();
        let mut wildcard = false;
        for item in &self.select().projection {
            match item {
                SelectItem::ExprWithAlias { expr, alias } if normalize(alias) == col => {
                    return self.column_of(expr);
                }
                SelectItem::UnnamedExpr(expr) => {
                    if let Some(name) = self.column_of(expr) {
                        if name == col {
                            return Some(name);
                        }
                    }
                }
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => wildcard = true,
                _ => {}
            }
        }
        wildcard.then_some(col)
    }

    /// The column `expr` reads, when it is a plain (possibly qualified) column reference.
    fn column_of(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Identifier(ident) => Some(normalize(ident)),
            Expr::CompoundIdentifier(idents) => {
                let (last, prefix) = idents.split_last()?;
                let qualifier =
                    &self.qualifier[self.qualifier.len().saturating_sub(prefix.len())..];
                let same = prefix.len() <= self.qualifier.len()
                    && prefix
                        .iter()
                        .zip(qualifier)
                        .all(|(a, b)| normalize(a) == normalize(b));
                same.then(|| normalize(last))
            }
            Expr::Nested(inner) => self.column_of(inner),
            _ => None,
        }
    }

    /// The query restricted to heap pages `[lower, upper)`; `None` leaves that side open. The
    /// condition is added to the query's own `WHERE`, so Postgres 14+ reads only those pages
    /// (a TID Range Scan). `ORDER BY` is dropped: partitions are read in no particular order.
    pub fn with_page_range(&self, lower: Option<u64>, upper: Option<u64>) -> String {
        let mut query = self.query.clone();
        query.order_by = None;
        let SetExpr::Select(select) = query.body.as_mut() else {
            unreachable!("checked in parse");
        };
        let mut ctid = self.qualifier.clone();
        ctid.push(Ident::new("ctid"));
        let bound = |op: BinaryOperator, page: u64| -> Expr {
            let tid = Parser::new(&PostgreSqlDialect {})
                .try_with_sql(&format!("'({page},0)'::tid"))
                .and_then(|mut p| p.parse_expr())
                .expect("a tid literal parses");
            Expr::BinaryOp {
                left: Box::new(Expr::CompoundIdentifier(ctid.clone())),
                op,
                right: Box::new(tid),
            }
        };
        let conditions = [
            lower.map(|page| bound(BinaryOperator::GtEq, page)),
            upper.map(|page| bound(BinaryOperator::Lt, page)),
        ];
        for condition in conditions.into_iter().flatten() {
            select.selection = Some(match select.selection.take() {
                None => condition,
                Some(existing) => Expr::BinaryOp {
                    left: Box::new(Expr::Nested(Box::new(existing))),
                    op: BinaryOperator::And,
                    right: Box::new(condition),
                },
            });
        }
        query.to_string()
    }

    /// One query per partition, splitting `pages` heap pages into `num` page ranges. The first
    /// range is open below and the last open above, so pages added after `pages` was read are
    /// still covered.
    pub fn page_range_queries(&self, pages: u64, num: usize) -> Vec<String> {
        let num = num.max(1);
        let boundary = |i: usize| (u128::from(pages) * i as u128 / num as u128) as u64;
        (0..num)
            .map(|i| {
                let lower = (i > 0).then(|| boundary(i));
                let upper = (i + 1 < num).then(|| boundary(i + 1));
                self.with_page_range(lower, upper)
            })
            .collect()
    }
}

/// Where a result column's values come from: a column of one of the base tables the query
/// reads, possibly through joins. Used to look up that column's statistics (#1237, #1239).
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnOrigin {
    /// Tables the column could belong to, as written: one when the reference is qualified,
    /// every table in `FROM` when it isn't (the caller keeps the one that has the column).
    pub tables: Vec<String>,
    /// The column name, normalized like Postgres does.
    pub column: String,
    /// The query has no `WHERE`, `HAVING`, `LIMIT`, `OFFSET` or `FETCH`, so the column's values
    /// should span about the same range as the table's. Joins are assumed not to narrow it.
    pub unfiltered: bool,
}

impl ColumnOrigin {
    /// Trace result column `col` of `sql` back to a base-table column, or `None` when it is
    /// computed, comes from a subquery or CTE, or the query isn't a single `SELECT`.
    pub fn resolve(sql: &str, col: &str) -> Option<Self> {
        let mut ast = Parser::parse_sql(&PostgreSqlDialect {}, sql).ok()?;
        if ast.len() != 1 {
            return None;
        }
        let Statement::Query(query) = ast.remove(0) else {
            return None;
        };
        if query.with.is_some() {
            return None;
        }
        let SetExpr::Select(select) = query.body.as_ref() else {
            return None;
        };
        // (name as written, the identifiers a column reference may be qualified with)
        let mut tables: Vec<(String, Vec<Ident>)> = vec![];
        for twj in &select.from {
            for factor in
                std::iter::once(&twj.relation).chain(twj.joins.iter().map(|j| &j.relation))
            {
                let TableFactor::Table {
                    name,
                    alias,
                    args: None,
                    ..
                } = factor
                else {
                    return None;
                };
                let parts: Option<Vec<Ident>> = name
                    .0
                    .iter()
                    .map(|part| match part {
                        ObjectNamePart::Identifier(ident) => Some(ident.clone()),
                        ObjectNamePart::Function(_) => None,
                    })
                    .collect();
                let qualifier = match alias {
                    Some(alias) if !alias.columns.is_empty() => return None,
                    Some(alias) => vec![alias.name.clone()],
                    None => parts?,
                };
                tables.push((name.to_string(), qualifier));
            }
        }
        if tables.is_empty() {
            return None;
        }
        let matches = |prefix: &[Ident], qualifier: &[Ident]| {
            prefix.len() <= qualifier.len()
                && prefix
                    .iter()
                    .zip(&qualifier[qualifier.len() - prefix.len()..])
                    .all(|(a, b)| normalize(a) == normalize(b))
        };
        let reference = |expr: &Expr| -> Option<(Vec<String>, String)> {
            match expr {
                Expr::Identifier(ident) => Some((
                    tables.iter().map(|(name, _)| name.clone()).collect(),
                    normalize(ident),
                )),
                Expr::CompoundIdentifier(idents) => {
                    let (last, prefix) = idents.split_last()?;
                    let owners: Vec<String> = tables
                        .iter()
                        .filter(|(_, qualifier)| matches(prefix, qualifier))
                        .map(|(name, _)| name.clone())
                        .collect();
                    (owners.len() == 1).then(|| (owners, normalize(last)))
                }
                _ => None,
            }
        };
        let col = col.to_lowercase();
        let mut origin = None;
        let mut wildcard_tables: Vec<String> = vec![];
        for item in &select.projection {
            match item {
                SelectItem::ExprWithAlias { expr, alias } if normalize(alias) == col => {
                    origin = reference(expr);
                    break;
                }
                SelectItem::UnnamedExpr(expr) => {
                    let named = match expr {
                        Expr::Identifier(ident) => Some(normalize(ident)),
                        Expr::CompoundIdentifier(idents) => idents.last().map(normalize),
                        _ => None,
                    };
                    if named.as_deref() == Some(col.as_str()) {
                        origin = reference(expr);
                        break;
                    }
                }
                SelectItem::Wildcard(_) => {
                    wildcard_tables.extend(tables.iter().map(|(name, _)| name.clone()))
                }
                SelectItem::QualifiedWildcard(
                    SelectItemQualifiedWildcardKind::ObjectName(name),
                    _,
                ) => {
                    let prefix: Vec<Ident> = name
                        .0
                        .iter()
                        .filter_map(|part| part.as_ident().cloned())
                        .collect();
                    wildcard_tables.extend(
                        tables
                            .iter()
                            .filter(|(_, qualifier)| matches(&prefix, qualifier))
                            .map(|(name, _)| name.clone()),
                    );
                }
                _ => {}
            }
        }
        let (tables, column) = match origin {
            Some(found) => found,
            None if !wildcard_tables.is_empty() => {
                wildcard_tables.dedup();
                (wildcard_tables, col)
            }
            None => return None,
        };
        let unfiltered = select.selection.is_none()
            && select.having.is_none()
            && select.prewhere.is_none()
            && select.qualify.is_none()
            && query.limit_clause.is_none()
            && query.fetch.is_none();
        Some(Self {
            tables,
            column,
            unfiltered,
        })
    }
}

/// What `pg_stats` says about the distribution of a numeric column.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnStats {
    null_frac: f64,
    /// Most common values and the fraction of rows holding each.
    mcv: Vec<(f64, f64)>,
    /// Bounds of equally populated buckets over the remaining values, ascending.
    histogram: Vec<f64>,
}

/// Parse a one-dimensional numeric array in Postgres text form, e.g. `{1,2.5,-3}`.
fn parse_array(text: &str) -> Option<Vec<f64>> {
    let inner = text.trim().strip_prefix('{')?.strip_suffix('}')?;
    if inner.is_empty() {
        return Some(vec![]);
    }
    inner
        .split(',')
        .map(|v| v.trim().trim_matches('"').parse::<f64>().ok())
        .collect()
}

impl ColumnStats {
    /// Build from a `pg_stats` row: `null_frac`, `most_common_vals::text`, `most_common_freqs`
    /// and `histogram_bounds::text`. `None` when the values aren't numeric or there's nothing to
    /// go on.
    pub fn from_pg_stats(
        null_frac: f32,
        most_common_vals: Option<&str>,
        most_common_freqs: Option<&[f32]>,
        histogram_bounds: Option<&str>,
    ) -> Option<Self> {
        let mcv = match (most_common_vals, most_common_freqs) {
            (Some(vals), Some(freqs)) => {
                let vals = parse_array(vals)?;
                if vals.len() != freqs.len() {
                    return None;
                }
                vals.into_iter()
                    .zip(freqs.iter().map(|&f| f64::from(f)))
                    .collect()
            }
            _ => vec![],
        };
        let histogram = match histogram_bounds {
            Some(bounds) => parse_array(bounds)?,
            None => vec![],
        };
        if histogram.windows(2).any(|w| w[0] > w[1]) {
            return None;
        }
        if histogram.len() < 2 && mcv.is_empty() {
            return None;
        }
        Some(Self {
            null_frac: f64::from(null_frac),
            mcv,
            histogram,
        })
    }

    /// Estimated fraction of rows whose value is below `x`.
    fn below(&self, x: f64) -> f64 {
        let mcv_mass: f64 = self.mcv.iter().map(|&(_, f)| f).sum();
        let mcv_below: f64 = self
            .mcv
            .iter()
            .filter(|&&(v, _)| v < x)
            .map(|&(_, f)| f)
            .sum();
        let h = &self.histogram;
        let hist_below = if h.len() < 2 {
            0.0
        } else {
            let mass = (1.0 - self.null_frac - mcv_mass).max(0.0);
            let buckets = (h.len() - 1) as f64;
            let position = if x <= h[0] {
                0.0
            } else if x > h[h.len() - 1] {
                buckets
            } else {
                // h[j] < x <= h[j + 1]
                let j = h.partition_point(|&b| b < x) - 1;
                let width = h[j + 1] - h[j];
                j as f64 + if width > 0.0 { (x - h[j]) / width } else { 1.0 }
            };
            mass * position / buckets
        };
        mcv_below + hist_below
    }

    /// The smallest and largest values the statistics know about.
    pub fn span(&self) -> Option<(f64, f64)> {
        let values = self.histogram.iter().chain(self.mcv.iter().map(|(v, _)| v));
        let lo = values.clone().copied().reduce(f64::min)?;
        let hi = values.copied().reduce(f64::max)?;
        Some((lo, hi))
    }

    /// The range of values the statistics know about, widened to integers: an estimate of the
    /// column's MIN and MAX that costs no query (#1237). It comes from a sample, so the real
    /// extremes can lie outside it; the caller leaves the outer partitions open.
    pub fn estimated_range(&self) -> Option<(i64, i64)> {
        let (lo, hi) = self.span()?;
        if !(lo.is_finite() && hi.is_finite()) || lo < i64::MIN as f64 || hi >= i64::MAX as f64 {
            return None;
        }
        Some((lo.floor() as i64, hi.ceil() as i64))
    }

    /// Split `[min, max]` into `num` ranges holding about the same number of rows. Returns
    /// `num + 1` non-decreasing bounds, starting at `min` and ending at `max + 1`, for
    /// `min <= col < max + 1` style ranges. `None` when the statistics don't describe the range
    /// well enough, e.g. when much of it lies outside the values they know (stale statistics on
    /// a growing key); the caller then splits into equal widths.
    pub fn balanced_bounds(&self, min: i64, max: i64, num: usize) -> Option<Vec<i64>> {
        if num == 0 || max < min {
            return None;
        }
        let end = max.checked_add(1)?;
        let (lo_value, hi_value) = self.span()?;
        let width = (end as f64) - (min as f64);
        let outside = (lo_value - min as f64).max(0.0) + (max as f64 - hi_value).max(0.0);
        if outside > 0.1 * width {
            return None;
        }
        let first = self.below(min as f64);
        let total = self.below(end as f64) - first;
        if total <= 1e-9 {
            return None;
        }
        let mut bounds = Vec::with_capacity(num + 1);
        bounds.push(min);
        for k in 1..num {
            let target = first + total * k as f64 / num as f64;
            // The smallest x in (previous bound, end] with below(x) >= target.
            let (mut lo, mut hi) = (*bounds.last().unwrap(), end);
            while lo < hi {
                // Floor division: truncating toward zero could give mid == hi for negative
                // bounds, and the loop would never end.
                let mid = (lo as i128 + hi as i128).div_euclid(2) as i64;
                if self.below(mid as f64) >= target {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            // At a value many rows share, `below` jumps past several targets at once. Stopping
            // just before the jump, when that is closer to the target, gives the value a
            // partition of its own instead of adding it to the rows below it.
            let previous = *bounds.last().unwrap();
            if lo > previous
                && target - self.below((lo - 1) as f64) < self.below(lo as f64) - target
            {
                lo -= 1;
            }
            bounds.push(lo);
        }
        bounds.push(end);
        Some(bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_plain_scans() {
        for sql in [
            "SELECT * FROM t",
            "SELECT a, b FROM public.t WHERE a > 1",
            "select x.a from t x where x.b = 'q' order by a",
            "SELECT upper(name) AS n, id FROM \"Orders\"",
            "SELECT accounts FROM t",
        ] {
            assert!(PlainTableScan::parse(sql).is_some(), "{sql}");
        }
    }

    #[test]
    fn rejects_everything_else() {
        for sql in [
            "SELECT count(*) FROM t",
            "SELECT a, sum(b) FROM t GROUP BY a",
            "SELECT DISTINCT a FROM t",
            "SELECT * FROM t LIMIT 10",
            "SELECT * FROM t OFFSET 10",
            "SELECT * FROM a JOIN b ON a.id = b.id",
            "SELECT * FROM a, b",
            "SELECT * FROM (SELECT * FROM t) s",
            "WITH c AS (SELECT 1) SELECT * FROM c",
            "SELECT * FROM a UNION ALL SELECT * FROM b",
            "SELECT a, row_number() OVER (ORDER BY a) FROM t",
            "SELECT * FROM generate_series(1, 10)",
            "SELECT * FROM t FOR UPDATE",
            "SELECT * FROM t AS x (p, q)",
            "SELECT 1; SELECT 2",
            "not sql",
        ] {
            assert!(PlainTableScan::parse(sql).is_none(), "{sql}");
        }
    }

    #[test]
    fn records_table_name_as_written() {
        let scan = PlainTableScan::parse("SELECT * FROM public.\"Orders\" o").unwrap();
        assert_eq!(scan.table, "public.\"Orders\"");
    }

    #[test]
    fn page_ranges_cover_the_table() {
        let scan =
            PlainTableScan::parse("SELECT * FROM t WHERE a = 1 OR b = 2 ORDER BY a").unwrap();
        let queries = scan.page_range_queries(100, 3);
        assert_eq!(
            queries,
            vec![
                "SELECT * FROM t WHERE (a = 1 OR b = 2) AND t.ctid < '(33,0)'::tid",
                "SELECT * FROM t WHERE ((a = 1 OR b = 2) AND t.ctid >= '(33,0)'::tid) AND t.ctid < '(66,0)'::tid",
                "SELECT * FROM t WHERE (a = 1 OR b = 2) AND t.ctid >= '(66,0)'::tid",
            ]
        );
    }

    #[test]
    fn page_ranges_use_the_alias_and_handle_one_partition() {
        let scan = PlainTableScan::parse("SELECT l.a FROM s.lineitem l").unwrap();
        assert_eq!(
            scan.page_range_queries(10, 1),
            vec!["SELECT l.a FROM s.lineitem l"]
        );
        assert_eq!(
            scan.page_range_queries(10, 2)[1],
            "SELECT l.a FROM s.lineitem l WHERE l.ctid >= '(5,0)'::tid"
        );
        let unaliased = PlainTableScan::parse("SELECT a FROM s.lineitem").unwrap();
        assert_eq!(
            unaliased.page_range_queries(10, 2)[0],
            "SELECT a FROM s.lineitem WHERE s.lineitem.ctid < '(5,0)'::tid"
        );
    }

    #[test]
    fn finds_the_column_behind_a_result_column() {
        let scan = PlainTableScan::parse(
            "SELECT o.id AS key, \"Amount\", total * 2 AS doubled, (o.qty) FROM orders o",
        )
        .unwrap();
        assert_eq!(scan.source_column("key").as_deref(), Some("id"));
        assert_eq!(scan.source_column("KEY").as_deref(), Some("id"));
        assert_eq!(scan.source_column("qty").as_deref(), Some("qty"));
        assert_eq!(scan.source_column("doubled"), None);
        assert_eq!(scan.source_column("missing"), None);
        let star = PlainTableScan::parse("SELECT *, a + 1 AS b FROM t").unwrap();
        assert_eq!(star.source_column("ID").as_deref(), Some("id"));
        assert_eq!(star.source_column("b"), None);
        let other = PlainTableScan::parse("SELECT x.id FROM t").unwrap();
        assert_eq!(other.source_column("id"), None);
    }

    #[test]
    fn parses_pg_stats_arrays() {
        let stats =
            ColumnStats::from_pg_stats(0.0, Some("{5,7}"), Some(&[0.5, 0.1]), Some("{1,10,20}"))
                .unwrap();
        assert_eq!(stats.mcv, vec![(5.0, 0.5), (7.0, 0.10000000149011612)]);
        assert_eq!(stats.histogram, vec![1.0, 10.0, 20.0]);
        assert!(ColumnStats::from_pg_stats(0.0, None, None, Some("{a,b}")).is_none());
        assert!(ColumnStats::from_pg_stats(0.0, None, None, Some("{3}")).is_none());
        assert!(ColumnStats::from_pg_stats(0.0, Some("{1}"), None, None).is_none());
    }

    #[test]
    fn balances_a_skewed_histogram() {
        // Half the rows between 0 and 10, the other half spread up to 1000.
        let stats = ColumnStats::from_pg_stats(0.0, None, None, Some("{0,5,10,500,1000}")).unwrap();
        let bounds = stats.balanced_bounds(0, 1000, 4).unwrap();
        assert_eq!(bounds, vec![0, 5, 10, 500, 1001]);
    }

    #[test]
    fn gives_a_heavy_value_its_own_partition() {
        // 60% of rows hold the value 42; the rest are uniform over 0..=100.
        let stats =
            ColumnStats::from_pg_stats(0.0, Some("{42}"), Some(&[0.6]), Some("{0,25,50,75,100}"))
                .unwrap();
        let bounds = stats.balanced_bounds(0, 100, 4).unwrap();
        assert_eq!(bounds.first(), Some(&0));
        assert_eq!(bounds.last(), Some(&101));
        assert!(bounds.windows(2).all(|w| w[0] <= w[1]), "{bounds:?}");
        // Some partition is exactly [42, 43).
        assert!(bounds.windows(2).any(|w| w == [42, 43]), "{bounds:?}");
    }

    #[test]
    fn falls_back_when_the_stats_miss_the_range() {
        let stats = ColumnStats::from_pg_stats(0.0, None, None, Some("{0,50,100}")).unwrap();
        // Stale: the key has grown to 1000 since the last ANALYZE.
        assert!(stats.balanced_bounds(0, 1000, 4).is_none());
        // Covered: a filtered query reading part of the range.
        let bounds = stats.balanced_bounds(20, 80, 3).unwrap();
        assert_eq!(bounds, vec![20, 40, 61, 81]);
        assert!(stats.balanced_bounds(5, 1, 2).is_none());
    }

    #[test]
    fn balanced_bounds_survive_extreme_ranges() {
        let stats = ColumnStats::from_pg_stats(
            0.0,
            None,
            None,
            Some("{-9223372036854775808,0,9223372036854775806}"),
        )
        .unwrap();
        let bounds = stats.balanced_bounds(i64::MIN, i64::MAX - 1, 4).unwrap();
        assert_eq!(bounds.len(), 5);
        assert!(bounds.windows(2).all(|w| w[0] <= w[1]), "{bounds:?}");
        assert!(stats.balanced_bounds(0, i64::MAX, 2).is_none());
    }

    #[test]
    fn resolves_columns_through_joins() {
        let sql = "SELECT l.*, o.o_orderdate, o.o_orderkey AS okey FROM s.lineitem l JOIN s.orders o ON o.o_orderkey = l.l_orderkey";
        let origin = ColumnOrigin::resolve(sql, "l_orderkey").unwrap();
        assert_eq!(origin.tables, vec!["s.lineitem"]);
        assert_eq!(origin.column, "l_orderkey");
        assert!(origin.unfiltered);
        let origin = ColumnOrigin::resolve(sql, "OKEY").unwrap();
        assert_eq!(
            (origin.tables, origin.column.as_str()),
            (vec!["s.orders".to_string()], "o_orderkey")
        );
        let origin = ColumnOrigin::resolve(sql, "o_orderdate").unwrap();
        assert_eq!(origin.tables, vec!["s.orders"]);

        let star = ColumnOrigin::resolve("SELECT * FROM a, b WHERE a.id = b.id", "id").unwrap();
        assert_eq!(star.tables, vec!["a", "b"]);
        assert!(!star.unfiltered);
        let bare = ColumnOrigin::resolve("SELECT id, name FROM a JOIN b USING (id)", "id").unwrap();
        assert_eq!(bare.tables, vec!["a", "b"]);
    }

    #[test]
    fn leaves_computed_columns_unresolved() {
        for (sql, col) in [
            ("SELECT id + 1 AS k FROM t", "k"),
            ("SELECT max(id) AS id FROM t", "id"),
            ("SELECT * FROM (SELECT id FROM t) s", "id"),
            ("WITH c AS (SELECT id FROM t) SELECT * FROM c", "id"),
            ("SELECT id FROM a UNION SELECT id FROM b", "id"),
            ("SELECT x.id FROM t", "id"),
            ("SELECT a FROM t", "b"),
        ] {
            assert!(ColumnOrigin::resolve(sql, col).is_none(), "{sql}");
        }
        assert!(
            !ColumnOrigin::resolve("SELECT * FROM t LIMIT 5", "id")
                .unwrap()
                .unfiltered
        );
        assert!(
            ColumnOrigin::resolve("SELECT id, count(*) FROM t GROUP BY id", "id")
                .unwrap()
                .unfiltered
        );
    }

    #[test]
    fn estimates_the_range_from_the_stats() {
        let stats =
            ColumnStats::from_pg_stats(0.0, Some("{-7.5}"), Some(&[0.1]), Some("{1,50,99.2}"))
                .unwrap();
        assert_eq!(stats.estimated_range(), Some((-8, 100)));
    }
}
