use crate::errors::ConnectorXError;
#[cfg(feature = "src_oracle")]
use crate::sources::oracle::OracleDialect;
use fehler::{throw, throws};
use log::{debug, trace, warn};
use sqlparser::ast::helpers::attached_token::AttachedToken;
use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, GroupByExpr, Ident, LimitClause, ObjectName, Query, Select, SelectFlavor,
    SelectItem, SetExpr, Statement, TableAlias, TableFactor, TableWithJoins, Value,
    WildcardAdditionalOptions,
};
use sqlparser::dialect::{Dialect, MsSqlDialect};
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Location, Token, Tokenizer};
#[cfg(feature = "src_oracle")]
use std::any::Any;

#[derive(Debug, Clone)]
pub enum CXQuery<Q = String> {
    Naked(Q),   // The query directly comes from the user
    Wrapped(Q), // The user query is already wrapped in a subquery
}

impl<Q: std::fmt::Display> std::fmt::Display for CXQuery<Q> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CXQuery::Naked(q) => write!(f, "{}", q),
            CXQuery::Wrapped(q) => write!(f, "{}", q),
        }
    }
}

impl<Q: AsRef<str>> CXQuery<Q> {
    pub fn as_str(&self) -> &str {
        match self {
            CXQuery::Naked(q) => q.as_ref(),
            CXQuery::Wrapped(q) => q.as_ref(),
        }
    }
}

impl From<&str> for CXQuery {
    fn from(s: &str) -> CXQuery<String> {
        CXQuery::Naked(s.to_string())
    }
}

impl From<&&str> for CXQuery {
    fn from(s: &&str) -> CXQuery<String> {
        CXQuery::Naked(s.to_string())
    }
}

impl From<&String> for CXQuery {
    fn from(s: &String) -> CXQuery {
        CXQuery::Naked(s.clone())
    }
}

impl From<&CXQuery> for CXQuery {
    fn from(q: &CXQuery) -> CXQuery {
        q.clone()
    }
}

impl CXQuery<String> {
    pub fn naked<Q: AsRef<str>>(q: Q) -> Self {
        CXQuery::Naked(q.as_ref().to_string())
    }
}

impl<Q: AsRef<str>> AsRef<str> for CXQuery<Q> {
    fn as_ref(&self) -> &str {
        match self {
            CXQuery::Naked(q) => q.as_ref(),
            CXQuery::Wrapped(q) => q.as_ref(),
        }
    }
}

impl<Q> CXQuery<Q> {
    pub fn map<F, U>(&self, f: F) -> CXQuery<U>
    where
        F: Fn(&Q) -> U,
    {
        match self {
            CXQuery::Naked(q) => CXQuery::Naked(f(q)),
            CXQuery::Wrapped(q) => CXQuery::Wrapped(f(q)),
        }
    }
}

impl<Q, E> CXQuery<Result<Q, E>> {
    pub fn result(self) -> Result<CXQuery<Q>, E> {
        match self {
            CXQuery::Naked(q) => q.map(CXQuery::Naked),
            CXQuery::Wrapped(q) => q.map(CXQuery::Wrapped),
        }
    }
}

fn number(n: impl ToString) -> Expr {
    Expr::value(Value::Number(n.to_string(), false))
}

fn function(name: &str, args: Vec<FunctionArg>) -> Expr {
    Expr::Function(Function {
        name: ObjectName::from(vec![Ident::new(name)]),
        uses_odbc_syntax: false,
        parameters: FunctionArguments::None,
        args: FunctionArguments::List(FunctionArgumentList {
            duplicate_treatment: None,
            args,
            clauses: vec![],
        }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: vec![],
    })
}

fn has_limit(query: &Query) -> bool {
    match &query.limit_clause {
        Some(LimitClause::LimitOffset { limit, .. }) => limit.is_some(),
        Some(LimitClause::OffsetCommaLimit { .. }) => true,
        None => false,
    }
}

fn has_offset(query: &Query) -> bool {
    match &query.limit_clause {
        Some(LimitClause::LimitOffset { offset, .. }) => offset.is_some(),
        Some(LimitClause::OffsetCommaLimit { .. }) => true,
        None => false,
    }
}

// set the LIMIT of a query, keeping any existing OFFSET
fn set_limit(query: &mut Query, n: u64) {
    match &mut query.limit_clause {
        Some(LimitClause::LimitOffset { limit, .. }) => *limit = Some(number(n)),
        Some(LimitClause::OffsetCommaLimit { limit, .. }) => *limit = number(n),
        None => {
            query.limit_clause = Some(LimitClause::LimitOffset {
                limit: Some(number(n)),
                offset: None,
                limit_by: vec![],
            })
        }
    }
}

// wrap a query into a derived table
fn wrap_query(
    query: &mut Query,
    projection: Vec<SelectItem>,
    selection: Option<Expr>,
    tmp_tab_name: &str,
) -> Statement {
    let with = query.with.clone();
    query.with = None;
    let alias = if tmp_tab_name.is_empty() {
        None
    } else {
        Some(TableAlias {
            explicit: true,
            name: Ident::new(tmp_tab_name),
            columns: vec![],
            at: None,
        })
    };
    Statement::Query(Box::new(Query {
        with,
        locks: vec![],
        body: Box::new(SetExpr::Select(Box::new(Select {
            select_token: AttachedToken::empty(),
            optimizer_hints: vec![],
            distinct: None,
            select_modifiers: None,
            top: None,
            top_before_distinct: false,
            projection,
            exclude: None,
            into: None,
            from: vec![TableWithJoins {
                relation: TableFactor::Derived {
                    lateral: false,
                    subquery: Box::new(query.clone()),
                    alias,
                    sample: None,
                },
                joins: vec![],
            }],
            lateral_views: vec![],
            prewhere: None,
            selection,
            connect_by: vec![],
            group_by: GroupByExpr::Expressions(vec![], vec![]),
            cluster_by: vec![],
            distribute_by: vec![],
            sort_by: vec![],
            having: None,
            named_window: vec![],
            qualify: None,
            window_before_qualify: false,
            value_table_mode: None,
            flavor: SelectFlavor::Standard,
        }))),
        order_by: None,
        limit_clause: None,
        fetch: None,
        for_clause: None,
        settings: None,
        format_clause: None,
        pipe_operators: vec![],
    }))
}

trait StatementExt {
    fn as_query(&self) -> Option<&Query>;
}

impl StatementExt for Statement {
    fn as_query(&self) -> Option<&Query> {
        match self {
            Statement::Query(q) => Some(q),
            _ => None,
        }
    }
}

trait QueryExt {
    fn as_select_mut(&mut self) -> Option<&mut Select>;
}

impl QueryExt for Query {
    fn as_select_mut(&mut self) -> Option<&mut Select> {
        match *self.body {
            SetExpr::Select(ref mut select) => Some(select),
            _ => None,
        }
    }
}

/// The byte offset of a tokenizer location, whose lines and columns count characters from 1.
pub(crate) fn byte_offset(sql: &str, location: Location) -> Option<usize> {
    let (mut line, mut column) = (1, 1);
    for (offset, ch) in sql.char_indices() {
        if (line, column) == (location.line, location.column) {
            return Some(offset);
        }
        if ch == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    None
}

/// Split the query hints (`OPTION (...)`) off the end of a SQL Server query.
///
/// T-SQL only allows them at the end of the outermost statement, so a query wrapped into a
/// derived table has to hand them over to the wrapping one. sqlparser doesn't know them: it
/// fails, or reads `FROM t OPTION (RECOMPILE)` as a table alias. Returns the query without its
/// hints, and the hints with a leading space (empty if there are none, or for another dialect).
fn split_query_hints<'a, T: Dialect>(sql: &'a str, dialect: &T) -> (&'a str, String) {
    let none = (sql, String::new());
    if !(dialect as &dyn Dialect).is::<MsSqlDialect>() {
        return none;
    }
    let Ok(tokens) = Tokenizer::new(dialect, sql).tokenize_with_location() else {
        return none;
    };
    let mut tokens: Vec<_> = tokens
        .into_iter()
        .filter(|t| !matches!(t.token, Token::Whitespace(_) | Token::EOF))
        .collect();
    while tokens.last().is_some_and(|t| t.token == Token::SemiColon) {
        tokens.pop();
    }
    if tokens.last().map(|t| &t.token) != Some(&Token::RParen) {
        return none;
    }

    // Walk back to the parenthesis matching the last one; OPTION must stand right before it.
    let mut depth = 0;
    let open = tokens.iter().rposition(|t| {
        match t.token {
            Token::RParen => depth += 1,
            Token::LParen => depth -= 1,
            _ => {}
        }
        depth == 0
    });
    let Some(option) = open.and_then(|i| i.checked_sub(1)).map(|i| &tokens[i]) else {
        return none;
    };
    let is_option = matches!(&option.token, Token::Word(w)
        if w.quote_style.is_none() && w.value.eq_ignore_ascii_case("OPTION"));
    let start = byte_offset(sql, option.span.start);
    // The end of a span is the location just after its token, if there is any text left.
    let end = byte_offset(sql, tokens[tokens.len() - 1].span.end).unwrap_or(sql.len());
    match start {
        Some(start) if is_option => (&sql[..start], format!(" {}", &sql[start..end])),
        _ => none,
    }
}

/// Whether a query reads rows: `WITH ... INSERT` and the like parse as a query too.
fn returns_rows(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(_) | SetExpr::Values(_) | SetExpr::Table(_) => true,
        SetExpr::Query(query) => returns_rows(&query.body),
        SetExpr::SetOperation { left, right, .. } => returns_rows(left) && returns_rows(right),
        _ => false,
    }
}

#[throws(ConnectorXError)]
pub fn count_query<T: Dialect>(sql: &CXQuery<String>, dialect: &T) -> CXQuery<String> {
    trace!("Incoming query: {}", sql);

    const COUNT_TMP_TAB_NAME: &str = "CXTMPTAB_COUNT";

    #[allow(unused_mut)]
    let mut table_alias = COUNT_TMP_TAB_NAME;

    // HACK: Some dialect (e.g. Oracle) does not support "AS" for alias
    #[cfg(feature = "src_oracle")]
    if dialect.type_id() == (OracleDialect {}.type_id()) {
        // table_alias = "";
        return CXQuery::Wrapped(format!(
            "SELECT COUNT(*) FROM ({}) {}",
            sql.as_str(),
            COUNT_TMP_TAB_NAME
        ));
    }

    let (_, hints) = split_query_hints(sql.as_str(), dialect);
    let sql = &sql.map(|sql| split_query_hints(sql, dialect).0.to_string());

    let tsql = match sql.map(|sql| Parser::parse_sql(dialect, sql)).result() {
        Ok(ast) => {
            let projection = vec![SelectItem::UnnamedExpr(function(
                "count",
                vec![FunctionArg::Unnamed(FunctionArgExpr::Wildcard)],
            ))];
            let ast_count: Statement = match ast {
                CXQuery::Naked(ast) => {
                    if ast.len() != 1 {
                        throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
                    }
                    let mut query = ast[0]
                        .as_query()
                        .ok_or_else(|| ConnectorXError::SqlQueryNotSupported(sql.to_string()))?
                        .clone();
                    if !has_offset(&query) {
                        query.order_by = None; // mssql offset must appear with order by
                    }
                    if !returns_rows(&query.body) {
                        throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
                    }
                    // a set operation (e.g. UNION ALL) has no SELECT of its own
                    if let Some(select) = query.as_select_mut() {
                        select.sort_by = vec![];
                    }
                    wrap_query(&mut query, projection, None, table_alias)
                }
                CXQuery::Wrapped(ast) => {
                    if ast.len() != 1 {
                        throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
                    }
                    let mut query = ast[0]
                        .as_query()
                        .ok_or_else(|| ConnectorXError::SqlQueryNotSupported(sql.to_string()))?
                        .clone();
                    let select = query
                        .as_select_mut()
                        .ok_or_else(|| ConnectorXError::SqlQueryNotSupported(sql.to_string()))?;
                    select.projection = projection;
                    Statement::Query(Box::new(query))
                }
            };
            format!("{}{}", ast_count, hints)
        }
        Err(e) => {
            warn!("parser error: {:?}, manually compose query string", e);
            format!(
                "SELECT COUNT(*) FROM ({}) as {}{}",
                sql.as_str(),
                COUNT_TMP_TAB_NAME,
                hints
            )
        }
    };

    debug!("Transformed count query: {}", tsql);
    CXQuery::Wrapped(tsql)
}

#[throws(ConnectorXError)]
pub fn limit0_query<T: Dialect>(sql: &CXQuery<String>, dialect: &T) -> CXQuery<String> {
    trace!("Incoming query: {}", sql);

    let sql = match Parser::parse_sql(dialect, sql.as_str()) {
        Ok(mut ast) => {
            if ast.len() != 1 {
                throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
            }

            match &mut ast[0] {
                Statement::Query(q) => {
                    set_limit(q, 0);
                }
                _ => throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string())),
            };

            format!("{}", ast[0])
        }
        Err(e) => {
            warn!("parser error: {:?}, manually compose query string", e);
            format!("{} LIMIT 0", sql.as_str())
        }
    };

    debug!("Transformed limit 0 query: {}", sql);
    CXQuery::Wrapped(sql)
}

/// Like limit0_query but with LIMIT 1. Used by SQLite where schema inference
/// requires at least one row when decl_type is not available.
#[throws(ConnectorXError)]
pub fn limit1_query<T: Dialect>(sql: &CXQuery<String>, dialect: &T) -> CXQuery<String> {
    trace!("Incoming query: {}", sql);

    let sql = match Parser::parse_sql(dialect, sql.as_str()) {
        Ok(mut ast) => {
            if ast.len() != 1 {
                throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
            }

            match &mut ast[0] {
                Statement::Query(q) => {
                    set_limit(q, 1);
                }
                _ => throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string())),
            };

            format!("{}", ast[0])
        }
        Err(e) => {
            warn!("parser error: {:?}, manually compose query string", e);
            format!("{} LIMIT 1", sql.as_str())
        }
    };

    debug!("Transformed limit 1 query: {}", sql);
    CXQuery::Wrapped(sql)
}

#[throws(ConnectorXError)]
#[cfg(feature = "src_oracle")]
pub fn limit0_query_oracle(sql: &CXQuery<String>) -> CXQuery<String> {
    trace!("Incoming oracle query: {}", sql);

    CXQuery::Wrapped(format!("SELECT * FROM ({}) WHERE 1=0", sql))

    // let ast = Parser::parse_sql(&OracleDialect {}, sql.as_str())?;
    // if ast.len() != 1 {
    //     throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
    // }
    // let ast_part: Statement;
    // let mut query = ast[0]
    //     .as_query()
    //     .ok_or_else(|| ConnectorXError::SqlQueryNotSupported(sql.to_string()))?
    //     .clone();

    // let selection = Expr::BinaryOp {
    //     left: Box::new(Expr::CompoundIdentifier(vec![Ident {
    //         value: "rownum".to_string(),
    //         quote_style: None,
    //     }])),
    //     op: BinaryOperator::Eq,
    //     right: Box::new(Expr::Value(Value::Number("1".to_string(), false))),
    // };
    // ast_part = wrap_query(&mut query, vec![SelectItem::Wildcard], Some(selection), "");

    // let tsql = format!("{}", ast_part);
    // debug!("Transformed limit 1 query: {}", tsql);
    // CXQuery::Wrapped(tsql)
}

#[throws(ConnectorXError)]
pub fn single_col_partition_query<T: Dialect>(
    sql: &str,
    col: &str,
    lower: i64,
    upper: i64,
    dialect: &T,
) -> String {
    single_col_partition_query_bounds(sql, col, Some(lower), Some(upper), dialect)?
}

/// The text of a partition condition: `lower <= alias.col AND alias.col < upper` (`<=` when
/// `upper_op` says so), leaving out a missing bound. `None` when both are missing.
fn bounds_condition(
    alias: &str,
    col: &str,
    lower: Option<&Expr>,
    upper: Option<&Expr>,
    upper_op: &BinaryOperator,
) -> Option<String> {
    let parts: Vec<String> = [
        lower.map(|l| format!("{l} <= {alias}.{col}")),
        upper.map(|u| format!("{alias}.{col} {upper_op} {u}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join(" AND "))
}

/// Like [`single_col_partition_query`], but either bound may be `None`, leaving that side of the
/// range open. The first and last partitions of a range ConnectorX looked up itself are open, so
/// values outside the range it saw (or estimated) are still read.
#[throws(ConnectorXError)]
pub fn single_col_partition_query_bounds<T: Dialect>(
    sql: &str,
    col: &str,
    lower: Option<i64>,
    upper: Option<i64>,
    dialect: &T,
) -> String {
    partition_query_with_bounds(
        sql,
        col,
        lower.map(number),
        upper.map(number),
        BinaryOperator::Lt,
        dialect,
    )?
}

/// Like [`single_col_partition_query_bounds`], for a SQL Server `uniqueidentifier` column: the
/// bounds are GUID literals, and the upper one is inclusive when `upper_inclusive` is set (the
/// last partition of a range ends at its maximum, which has no successor to compare with).
#[throws(ConnectorXError)]
pub fn single_col_partition_query_guid<T: Dialect>(
    sql: &str,
    col: &str,
    lower: Option<&str>,
    upper: Option<&str>,
    upper_inclusive: bool,
    dialect: &T,
) -> String {
    let literal = |g: &str| Expr::value(Value::SingleQuotedString(g.to_string()));
    let upper_op = if upper_inclusive {
        BinaryOperator::LtEq
    } else {
        BinaryOperator::Lt
    };
    partition_query_with_bounds(
        sql,
        col,
        lower.map(literal),
        upper.map(literal),
        upper_op,
        dialect,
    )?
}

/// Wrap `sql` as `SELECT * FROM (sql) AS CXTMPTAB_PART WHERE lower <= col AND col upper_op upper`.
#[throws(ConnectorXError)]
fn partition_query_with_bounds<T: Dialect>(
    sql: &str,
    col: &str,
    lower: Option<Expr>,
    upper: Option<Expr>,
    upper_op: BinaryOperator,
    dialect: &T,
) -> String {
    trace!("Incoming query: {}", sql);
    const PART_TMP_TAB_NAME: &str = "CXTMPTAB_PART";

    #[allow(unused_mut)]
    let mut table_alias = PART_TMP_TAB_NAME;
    #[allow(unused_mut)]
    let mut cid = Box::new(Expr::CompoundIdentifier(vec![
        Ident::new(PART_TMP_TAB_NAME),
        Ident::new(col),
    ]));

    // HACK: Some dialect (e.g. Oracle) does not support "AS" for alias
    #[cfg(feature = "src_oracle")]
    if dialect.type_id() == (OracleDialect {}.type_id()) {
        return match bounds_condition(
            PART_TMP_TAB_NAME,
            col,
            lower.as_ref(),
            upper.as_ref(),
            &upper_op,
        ) {
            Some(cond) => format!("SELECT * FROM ({}) CXTMPTAB_PART WHERE {}", sql, cond),
            None => format!("SELECT * FROM ({}) CXTMPTAB_PART", sql),
        };
        // table_alias = "";
        // cid = Box::new(Expr::Identifier(Ident {
        //     value: col.to_string(),
        //     quote_style: None,
        // }));
    }

    let (sql, hints) = split_query_hints(sql, dialect);
    let tsql = match Parser::parse_sql(dialect, sql) {
        Ok(ast) => {
            if ast.len() != 1 {
                throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
            }

            let mut query = ast[0]
                .as_query()
                .ok_or_else(|| ConnectorXError::SqlQueryNotSupported(sql.to_string()))?
                .clone();

            if !returns_rows(&query.body) {
                throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
            }
            let has_top = query
                .as_select_mut()
                .is_some_and(|select| select.top.is_some());

            let lb = lower.map(|lower| Expr::BinaryOp {
                left: Box::new(lower),
                op: BinaryOperator::LtEq,
                right: cid.clone(),
            });

            let ub = upper.map(|upper| Expr::BinaryOp {
                left: cid,
                op: upper_op.clone(),
                right: Box::new(upper),
            });

            let selection = match (lb, ub) {
                (Some(lb), Some(ub)) => Some(Expr::BinaryOp {
                    left: Box::new(lb),
                    op: BinaryOperator::And,
                    right: Box::new(ub),
                }),
                (lb, ub) => lb.or(ub),
            };

            if !has_limit(&query) && !has_top && query.order_by.is_some() {
                // order by in a partition query does not make sense because partition is unordered.
                // clear the order by beceause mssql does not support order by in a derived table.
                // also order by in the derived table does not make any difference.
                query.order_by = None;
            }

            let ast_part: Statement = wrap_query(
                &mut query,
                vec![SelectItem::Wildcard(WildcardAdditionalOptions::default())],
                selection,
                table_alias,
            );
            format!("{}{}", ast_part, hints)
        }
        Err(e) => {
            warn!("parser error: {:?}, manually compose query string", e);
            match bounds_condition(
                PART_TMP_TAB_NAME,
                col,
                lower.as_ref(),
                upper.as_ref(),
                &upper_op,
            ) {
                Some(cond) => format!(
                    "SELECT * FROM ({}) AS CXTMPTAB_PART WHERE {}{}",
                    sql, cond, hints
                ),
                None => format!("SELECT * FROM ({}) AS CXTMPTAB_PART{}", sql, hints),
            }
        }
    };

    debug!("Transformed single column partition query: {}", tsql);
    tsql
}

#[throws(ConnectorXError)]
pub fn get_partition_range_query<T: Dialect>(sql: &str, col: &str, dialect: &T) -> String {
    trace!("Incoming query: {}", sql);
    const RANGE_TMP_TAB_NAME: &str = "CXTMPTAB_RANGE";

    #[allow(unused_mut)]
    let mut table_alias = RANGE_TMP_TAB_NAME;
    #[allow(unused_mut)]
    let mut args = vec![FunctionArg::Unnamed(FunctionArgExpr::Expr(
        Expr::CompoundIdentifier(vec![Ident::new(RANGE_TMP_TAB_NAME), Ident::new(col)]),
    ))];

    // HACK: Some dialect (e.g. Oracle) does not support "AS" for alias
    #[cfg(feature = "src_oracle")]
    if dialect.type_id() == (OracleDialect {}.type_id()) {
        return format!(
            "SELECT MIN({}.{}) as min, MAX({}.{}) as max FROM ({}) {}",
            RANGE_TMP_TAB_NAME, col, RANGE_TMP_TAB_NAME, col, sql, RANGE_TMP_TAB_NAME
        );
        // table_alias = "";
        // args = vec![FunctionArg::Unnamed(Expr::Identifier(Ident {
        //     value: col.to_string(),
        //     quote_style: None,
        // }))];
    }

    let (sql, hints) = split_query_hints(sql, dialect);
    let tsql = match Parser::parse_sql(dialect, sql) {
        Ok(ast) => {
            if ast.len() != 1 {
                throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
            }

            let mut query = ast[0]
                .as_query()
                .ok_or_else(|| ConnectorXError::SqlQueryNotSupported(sql.to_string()))?
                .clone();

            if !has_limit(&query) && !has_offset(&query) {
                query.order_by = None; // only omit orderby when there is no limit and offset in the query
            }
            let projection = vec![
                SelectItem::UnnamedExpr(function("min", args.clone())),
                SelectItem::UnnamedExpr(function("max", args)),
            ];
            let ast_range: Statement = wrap_query(&mut query, projection, None, table_alias);
            format!("{}{}", ast_range, hints)
        }
        Err(e) => {
            warn!("parser error: {:?}, manually compose query string", e);
            format!(
                "SELECT MIN({}.{}) as min, MAX({}.{}) as max FROM ({}) AS {}{}",
                RANGE_TMP_TAB_NAME, col, RANGE_TMP_TAB_NAME, col, sql, RANGE_TMP_TAB_NAME, hints
            )
        }
    };

    debug!("Transformed partition range query: {}", tsql);
    tsql
}

#[throws(ConnectorXError)]
pub fn get_partition_range_query_sep<T: Dialect>(
    sql: &str,
    col: &str,
    dialect: &T,
) -> (String, String) {
    trace!("Incoming query: {}", sql);
    const RANGE_TMP_TAB_NAME: &str = "CXTMPTAB_RANGE";

    let (sql_min, sql_max) = match Parser::parse_sql(dialect, sql) {
        Ok(ast) => {
            if ast.len() != 1 {
                throw!(ConnectorXError::SqlQueryNotSupported(sql.to_string()));
            }

            let mut query = ast[0]
                .as_query()
                .ok_or_else(|| ConnectorXError::SqlQueryNotSupported(sql.to_string()))?
                .clone();

            query.order_by = None;
            let args = vec![FunctionArg::Unnamed(FunctionArgExpr::Expr(
                Expr::CompoundIdentifier(vec![Ident::new(RANGE_TMP_TAB_NAME), Ident::new(col)]),
            ))];
            let min_proj = vec![SelectItem::UnnamedExpr(function("min", args.clone()))];
            let max_proj = vec![SelectItem::UnnamedExpr(function("max", args))];
            let ast_range_min: Statement =
                wrap_query(&mut query.clone(), min_proj, None, RANGE_TMP_TAB_NAME);
            let ast_range_max: Statement =
                wrap_query(&mut query, max_proj, None, RANGE_TMP_TAB_NAME);
            (format!("{}", ast_range_min), format!("{}", ast_range_max))
        }
        Err(e) => {
            warn!("parser error: {:?}, manually compose query string", e);
            (
                format!(
                    "SELECT MIN({}.{}) as min FROM ({}) AS {}",
                    RANGE_TMP_TAB_NAME, col, sql, RANGE_TMP_TAB_NAME
                ),
                format!(
                    "SELECT MAX({}.{}) as max FROM ({}) AS {}",
                    RANGE_TMP_TAB_NAME, col, sql, RANGE_TMP_TAB_NAME
                ),
            )
        }
    };
    debug!(
        "Transformed separated partition range query: {}, {}",
        sql_min, sql_max
    );
    (sql_min, sql_max)
}

#[cfg(test)]
mod tests {
    use super::{
        count_query, get_partition_range_query, get_partition_range_query_sep, limit0_query,
        limit1_query, single_col_partition_query, single_col_partition_query_guid,
        split_query_hints, CXQuery,
    };
    use crate::errors::ConnectorXError;
    use sqlparser::dialect::{GenericDialect, MsSqlDialect, MySqlDialect};

    #[test]
    fn preserves_query_variant_and_maps_values() {
        let naked = CXQuery::naked("select 1");
        assert_eq!(naked.as_str(), "select 1");
        assert!(matches!(naked.map(|query| query.len()), CXQuery::Naked(8)));
        assert_eq!(
            CXQuery::Wrapped("select 1".to_string()).to_string(),
            "select 1"
        );
    }

    #[test]
    fn unwraps_successful_and_failed_query_results() {
        let naked: CXQuery<Result<&str, &str>> = CXQuery::Naked(Ok("select 1"));
        assert_eq!(naked.result().unwrap().as_str(), "select 1");

        let wrapped: CXQuery<Result<&str, &str>> = CXQuery::Wrapped(Err("bad"));
        assert!(matches!(wrapped.result(), Err("bad")));
    }

    #[test]
    fn transforms_count_and_limit_queries() {
        let query = CXQuery::naked("SELECT id FROM items ORDER BY id");
        let dialect = GenericDialect {};
        assert!(count_query(&query, &dialect)
            .unwrap()
            .as_str()
            .to_ascii_lowercase()
            .contains("count"));
        assert!(limit0_query(&query, &dialect)
            .unwrap()
            .as_str()
            .contains("LIMIT 0"));
        assert!(limit1_query(&query, &dialect)
            .unwrap()
            .as_str()
            .contains("LIMIT 1"));
    }

    #[test]
    fn uses_fallback_for_unparseable_limit_query() {
        let query = CXQuery::naked("SELECT FROM");
        assert_eq!(
            limit0_query(&query, &GenericDialect {}).unwrap().as_str(),
            "SELECT FROM LIMIT 0"
        );
        assert_eq!(
            limit1_query(&query, &GenericDialect {}).unwrap().as_str(),
            "SELECT FROM LIMIT 1"
        );
    }

    #[test]
    fn rejects_multiple_and_non_select_queries() {
        let dialect = GenericDialect {};
        assert!(matches!(
            count_query(&CXQuery::naked("SELECT 1; SELECT 2"), &dialect),
            Err(ConnectorXError::SqlQueryNotSupported(_))
        ));
        assert!(matches!(
            limit0_query(&CXQuery::naked("INSERT INTO items VALUES (1)"), &dialect),
            Err(ConnectorXError::SqlQueryNotSupported(_))
        ));
    }

    #[test]
    fn creates_partition_and_range_queries() {
        let dialect = GenericDialect {};
        let partition = single_col_partition_query(
            "SELECT id, value FROM items ORDER BY id",
            "id",
            10,
            20,
            &dialect,
        )
        .unwrap();
        assert!(partition.contains("CXTMPTAB_PART"));
        assert!(partition.contains("10"));
        assert!(partition.contains("20"));
        assert!(!partition.contains("ORDER BY id"));

        let range =
            get_partition_range_query("SELECT id FROM items ORDER BY id", "id", &dialect).unwrap();
        let range_lower = range.to_ascii_lowercase();
        assert!(range_lower.contains("min"));
        assert!(range_lower.contains("max"));
        assert!(range.contains("CXTMPTAB_RANGE"));

        let (min, max) =
            get_partition_range_query_sep("SELECT id FROM items ORDER BY id", "id", &dialect)
                .unwrap();
        assert!(min.to_ascii_lowercase().contains("min"));
        assert!(min.contains("CXTMPTAB_RANGE"));
        assert!(max.to_ascii_lowercase().contains("max"));
        assert!(max.contains("CXTMPTAB_RANGE"));
    }

    #[test]
    fn creates_guid_partition_queries() {
        let (lo, hi) = (
            "00000000-0000-0000-0000-000000000001",
            "00000000-0000-0000-0000-000000000002",
        );
        let both = single_col_partition_query_guid(
            "SELECT id, g FROM t",
            "g",
            Some(lo),
            Some(hi),
            false,
            &MsSqlDialect {},
        )
        .unwrap();
        assert_eq!(
            both,
            format!(
                "SELECT * FROM (SELECT id, g FROM t) AS CXTMPTAB_PART \
                 WHERE '{lo}' <= CXTMPTAB_PART.g AND CXTMPTAB_PART.g < '{hi}'"
            )
        );
        let last = single_col_partition_query_guid(
            "SELECT g FROM t",
            "g",
            None,
            Some(hi),
            true,
            &MsSqlDialect {},
        )
        .unwrap();
        assert!(
            last.ends_with(&format!("WHERE CXTMPTAB_PART.g <= '{hi}'")),
            "{last}"
        );
        // Unparseable SQL falls back to composing the condition as text.
        let fallback = single_col_partition_query_guid(
            "not sql",
            "g",
            Some(lo),
            Some(hi),
            true,
            &MsSqlDialect {},
        )
        .unwrap();
        assert_eq!(
            fallback,
            format!(
                "SELECT * FROM (not sql) AS CXTMPTAB_PART \
                 WHERE '{lo}' <= CXTMPTAB_PART.g AND CXTMPTAB_PART.g <= '{hi}'"
            )
        );
    }

    #[test]
    fn clears_mssql_ordering_only_when_safe() {
        let query = single_col_partition_query(
            "SELECT id FROM items ORDER BY id",
            "id",
            0,
            1,
            &MsSqlDialect {},
        )
        .unwrap();
        assert!(!query.contains("ORDER BY id"));
    }

    #[test]
    fn limit_queries_keep_existing_offset() {
        let query = CXQuery::naked("SELECT id FROM items ORDER BY id LIMIT 5 OFFSET 2");
        assert_eq!(
            limit0_query(&query, &GenericDialect {}).unwrap().as_str(),
            "SELECT id FROM items ORDER BY id LIMIT 0 OFFSET 2"
        );
        let query = CXQuery::naked("SELECT id FROM items LIMIT 2, 10");
        assert_eq!(
            limit1_query(&query, &MySqlDialect {}).unwrap().as_str(),
            "SELECT id FROM items LIMIT 2, 1"
        );
    }

    #[test]
    fn keeps_ordering_when_query_has_limit_or_offset() {
        let sql = "SELECT id FROM items ORDER BY id LIMIT 5 OFFSET 2";
        let dialect = GenericDialect {};
        assert!(count_query(&CXQuery::naked(sql), &dialect)
            .unwrap()
            .as_str()
            .contains("ORDER BY id"));
        assert!(single_col_partition_query(sql, "id", 0, 1, &dialect)
            .unwrap()
            .contains("ORDER BY id"));
        assert!(get_partition_range_query(sql, "id", &dialect)
            .unwrap()
            .contains("ORDER BY id"));
    }

    #[test]
    fn converts_strings_and_queries_into_naked_queries() {
        let s = String::from("SELECT 1");
        let r: &str = "SELECT 1";
        for q in [CXQuery::from(r), CXQuery::from(&r), CXQuery::from(&s)] {
            assert!(matches!(&q, CXQuery::Naked(sql) if sql == "SELECT 1"));
        }
        let wrapped = CXQuery::Wrapped("SELECT 2".to_string());
        assert!(matches!(CXQuery::from(&wrapped), CXQuery::Wrapped(sql) if sql == "SELECT 2"));
        assert_eq!(AsRef::<str>::as_ref(&wrapped), "SELECT 2");
    }

    /// A wrapped query keeps its FROM clause and only gets a count projection.
    #[test]
    fn counts_wrapped_queries_by_replacing_the_projection() {
        let dialect = sqlparser::dialect::GenericDialect {};
        let wrapped = CXQuery::Wrapped("SELECT a, b FROM t WHERE a > 1".to_string());
        let count = count_query(&wrapped, &dialect).unwrap().to_string();
        assert_eq!(count, "SELECT count(*) FROM t WHERE a > 1");

        for bad in ["SELECT 1; SELECT 2", "INSERT INTO t VALUES (1)"] {
            let q = CXQuery::Wrapped(bad.to_string());
            assert!(count_query(&q, &dialect).is_err(), "{bad}");
        }
    }

    /// When the parser gives up, the count and range queries are composed as
    /// strings around the original SQL instead.
    #[test]
    fn falls_back_to_string_composition_for_unparseable_sql() {
        let dialect = sqlparser::dialect::GenericDialect {};
        let sql = "SELECT FROM";
        let count = count_query(&CXQuery::naked(sql), &dialect)
            .unwrap()
            .to_string();
        assert_eq!(
            count,
            format!("SELECT COUNT(*) FROM ({sql}) as CXTMPTAB_COUNT")
        );

        let (min, max) = get_partition_range_query_sep(sql, "id", &dialect).unwrap();
        assert_eq!(
            min,
            format!("SELECT MIN(CXTMPTAB_RANGE.id) as min FROM ({sql}) AS CXTMPTAB_RANGE")
        );
        assert_eq!(
            max,
            format!("SELECT MAX(CXTMPTAB_RANGE.id) as max FROM ({sql}) AS CXTMPTAB_RANGE")
        );
        assert!(get_partition_range_query_sep("SELECT 1; SELECT 2", "id", &dialect).is_err());
    }

    /// Oracle does not accept `AS` before a table alias.
    #[cfg(feature = "src_oracle")]
    #[test]
    fn oracle_count_query_has_no_as_before_the_alias() {
        let count = count_query(
            &CXQuery::naked("SELECT * FROM t"),
            &crate::sources::oracle::OracleDialect {},
        )
        .unwrap()
        .to_string();
        assert_eq!(
            count,
            "SELECT COUNT(*) FROM (SELECT * FROM t) CXTMPTAB_COUNT"
        );
    }

    /// Postgres JSON operators survive the count, limit and partition rewrites (#121).
    #[test]
    fn postgres_json_operators_survive_rewrites() {
        use sqlparser::{dialect::PostgreSqlDialect, parser::Parser};

        let dialect = PostgreSqlDialect {};
        for (sql, ops) in [
            ("SELECT id, j -> 'a' AS a FROM t", &["->"][..]),
            (
                "SELECT id, j ->> 'a' AS a, j #> '{a,b}' AS b, j #>> '{a,b}' AS c FROM t",
                &["->>", "#>", "#>>"][..],
            ),
            ("SELECT id FROM t WHERE j @> '{\"a\": 1}'", &["@>"][..]),
        ] {
            // Parsed, so the rewrites below go through the AST, not the string fallback.
            Parser::parse_sql(&dialect, sql).unwrap();
            let query = CXQuery::naked(sql);
            let count = count_query(&query, &dialect).unwrap().to_string();
            assert!(count.starts_with("SELECT count(*) FROM ("), "{count}");
            let rewritten = [
                count,
                limit0_query(&query, &dialect).unwrap().to_string(),
                single_col_partition_query(sql, "id", 0, 10, &dialect).unwrap(),
                get_partition_range_query(sql, "id", &dialect).unwrap(),
            ];
            for q in &rewritten {
                Parser::parse_sql(&dialect, q).unwrap();
                for op in ops {
                    assert!(q.contains(&format!(" {op} ")), "{op} missing in {q}");
                }
            }
        }
    }

    /// Set operations have no SELECT of their own, but can be counted and partitioned (#1279).
    #[test]
    fn rewrites_set_operations() {
        let sql = "SELECT id FROM t UNION ALL SELECT id FROM u ORDER BY id";
        let body = "SELECT id FROM t UNION ALL SELECT id FROM u";
        let count = |sql: &str| count_query(&CXQuery::naked(sql), &MsSqlDialect {});
        assert_eq!(
            count(sql).unwrap().as_str(),
            format!("SELECT count(*) FROM ({body}) AS CXTMPTAB_COUNT")
        );
        let part = single_col_partition_query(sql, "id", 0, 10, &MsSqlDialect {}).unwrap();
        assert_eq!(
            part,
            format!(
                "SELECT * FROM ({body}) AS CXTMPTAB_PART \
                 WHERE 0 <= CXTMPTAB_PART.id AND CXTMPTAB_PART.id < 10"
            )
        );
        assert_eq!(
            count_query(&CXQuery::Wrapped(part), &MsSqlDialect {})
                .unwrap()
                .as_str(),
            format!(
                "SELECT count(*) FROM ({body}) AS CXTMPTAB_PART \
                 WHERE 0 <= CXTMPTAB_PART.id AND CXTMPTAB_PART.id < 10"
            )
        );
        assert!(matches!(
            count("WITH c AS (SELECT 1 AS a) INSERT INTO t SELECT a FROM c"),
            Err(ConnectorXError::SqlQueryNotSupported(_))
        ));
    }

    /// SQL Server query hints move to the end of the wrapping query (#1279).
    #[test]
    fn moves_mssql_query_hints_to_the_outer_query() {
        let dialect = MsSqlDialect {};
        for (sql, body, hints) in [
            (
                "SELECT id FROM t OPTION (MAXDOP 1)",
                "SELECT id FROM t",
                "OPTION (MAXDOP 1)",
            ),
            // would parse as a table alias
            (
                "SELECT id FROM t option(RECOMPILE) ; ",
                "SELECT id FROM t",
                "option(RECOMPILE)",
            ),
            (
                "SELECT id FROM t\nWHERE s = N'é (OPTION'\nOPTION (HASH JOIN, \
                 OPTIMIZE FOR (@p = 1)) -- done",
                "SELECT id FROM t WHERE s = N'é (OPTION'",
                "OPTION (HASH JOIN, OPTIMIZE FOR (@p = 1))",
            ),
        ] {
            let count = count_query(&CXQuery::naked(sql), &dialect).unwrap();
            assert_eq!(
                count.as_str(),
                format!("SELECT count(*) FROM ({body}) AS CXTMPTAB_COUNT {hints}")
            );
            assert_eq!(
                get_partition_range_query(sql, "id", &dialect).unwrap(),
                format!(
                    "SELECT min(CXTMPTAB_RANGE.id), max(CXTMPTAB_RANGE.id) \
                     FROM ({body}) AS CXTMPTAB_RANGE {hints}"
                )
            );
            let part = single_col_partition_query(sql, "id", 0, 10, &dialect).unwrap();
            let condition = "WHERE 0 <= CXTMPTAB_PART.id AND CXTMPTAB_PART.id < 10";
            assert_eq!(
                part,
                format!("SELECT * FROM ({body}) AS CXTMPTAB_PART {condition} {hints}")
            );
            assert_eq!(
                count_query(&CXQuery::Wrapped(part), &dialect)
                    .unwrap()
                    .as_str(),
                format!("SELECT count(*) FROM ({body}) AS CXTMPTAB_PART {condition} {hints}")
            );
        }

        // the string fallback moves them too
        assert_eq!(
            count_query(&CXQuery::naked("SELECT FROM OPTION (MAXDOP 1)"), &dialect)
                .unwrap()
                .as_str(),
            "SELECT COUNT(*) FROM (SELECT FROM ) as CXTMPTAB_COUNT OPTION (MAXDOP 1)"
        );
    }

    #[test]
    fn leaves_queries_without_trailing_hints_alone() {
        for sql in [
            "",
            ")",
            "SELECT COUNT(id)",
            "SELECT 'OPTION (MAXDOP 1)'",
            "SELECT id FROM t -- OPTION (MAXDOP 1)",
            "SELECT id FROM [option] (NOLOCK)",
        ] {
            assert_eq!(
                split_query_hints(sql, &MsSqlDialect {}),
                (sql, String::new())
            );
        }
        let sql = "SELECT id FROM t OPTION (a)";
        assert_eq!(
            split_query_hints(sql, &GenericDialect {}),
            (sql, String::new())
        );
    }
}
