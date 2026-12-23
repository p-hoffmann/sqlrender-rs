//! A [`Catalog`] from rows: [`RowCatalog`], built from [`CatalogRow`]s or from tab-separated
//! text, as the bindings take a target's catalog.

use super::api::{Catalog, Column, Table};
use super::types::NType;
use super::ParseNameError;

/// One column of a target's table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRow {
    /// The schema, as the target spells it.
    pub schema: String,
    /// The table, as the target spells it.
    pub table: String,
    /// The column, as the target spells it.
    pub column: String,
    /// The target's name of the column's type ([`Column::target_type`]).
    pub target_type: String,
    /// The type the source engine sees, where the caller knows it ([`Column::source_type`]).
    pub source_type: Option<NType>,
}

/// Why a line is not a [`CatalogRow`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RowError {
    /// Not 4 or 5 tab-separated fields, or an empty one of the first 4.
    Fields {
        /// The number of fields the line has.
        found: usize,
    },
    /// The source type is not a neutral type name ([`NType`]'s `FromStr`).
    SourceType(ParseNameError),
}

impl std::fmt::Display for RowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RowError::Fields { found } => write!(
                f,
                "expected schema<TAB>table<TAB>column<TAB>type[<TAB>source_type], got {found} \
                 field(s)"
            ),
            RowError::SourceType(e) => std::fmt::Display::fmt(e, f),
        }
    }
}

impl std::error::Error for RowError {}

impl CatalogRow {
    /// The row of a `schema<TAB>table<TAB>column<TAB>type[<TAB>source_type]` line, without its
    /// source type, and the text of that (trimmed; `None` if absent or blank), for a caller that
    /// reads source types its own way. The type is trimmed, the names are kept as written.
    pub fn split(line: &str) -> Result<(CatalogRow, Option<&str>), RowError> {
        let f: Vec<&str> = line.split('\t').collect();
        if !(4..=5).contains(&f.len()) || f[..4].iter().any(|x| x.is_empty()) {
            return Err(RowError::Fields { found: f.len() });
        }
        let row = CatalogRow {
            schema: f[0].to_string(),
            table: f[1].to_string(),
            column: f[2].to_string(),
            target_type: f[3].trim().to_string(),
            source_type: None,
        };
        let source = f.get(4).map(|t| t.trim()).filter(|t| !t.is_empty());
        Ok((row, source))
    }
}

impl std::str::FromStr for CatalogRow {
    type Err = RowError;

    /// [`CatalogRow::split`], with the source type read by [`NType`]'s `FromStr`.
    fn from_str(line: &str) -> Result<Self, Self::Err> {
        let (mut row, source) = CatalogRow::split(line)?;
        row.source_type = source
            .map(str::parse::<NType>)
            .transpose()
            .map_err(RowError::SourceType)?;
        Ok(row)
    }
}

/// Why a text is not a [`RowCatalog`]: the line, from 1, and what is wrong with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError {
    /// The line, counted from 1 (blank lines included).
    pub line: usize,
    /// What is wrong with it.
    pub error: RowError,
}

impl std::fmt::Display for CatalogError {
    /// `catalog line <n>: <error>`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "catalog line {}: {}", self.line, self.error)
    }
}

impl std::error::Error for CatalogError {}

/// A target's catalog given as rows, one per column. A schema or table name matches exactly
/// first, then ignoring ASCII case where that finds a single spelling; a table's columns are in
/// row order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowCatalog {
    rows: Vec<CatalogRow>,
}

impl RowCatalog {
    /// The catalog of `rows`.
    pub fn new(rows: Vec<CatalogRow>) -> Self {
        RowCatalog { rows }
    }

    /// The catalog of a tab-separated text, one [`CatalogRow`] per line (its `FromStr`); blank
    /// lines are skipped. An error names the line.
    pub fn from_tsv(text: &str) -> Result<Self, CatalogError> {
        text.lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
            .map(|(i, line)| {
                line.parse::<CatalogRow>()
                    .map_err(|error| CatalogError { line: i + 1, error })
            })
            .collect()
    }

    /// The rows, in order.
    pub fn rows(&self) -> &[CatalogRow] {
        &self.rows
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The schemas, each spelling once, in the order they first appear.
    pub fn schemas(&self) -> Vec<&str> {
        let mut schemas: Vec<&str> = Vec::new();
        for row in &self.rows {
            if !schemas.contains(&row.schema.as_str()) {
                schemas.push(&row.schema);
            }
        }
        schemas
    }

    /// The one of `names` that `wanted` names: exactly, else ignoring case if all such names
    /// are spelled alike.
    fn pick<'a>(names: impl Iterator<Item = &'a str>, wanted: &str) -> Option<&'a str> {
        let names: Vec<&str> = names.collect();
        names.iter().copied().find(|n| *n == wanted).or_else(|| {
            let mut hits = names
                .iter()
                .copied()
                .filter(|n| n.eq_ignore_ascii_case(wanted));
            let first = hits.next()?;
            hits.all(|h| h == first).then_some(first)
        })
    }
}

impl FromIterator<CatalogRow> for RowCatalog {
    fn from_iter<I: IntoIterator<Item = CatalogRow>>(rows: I) -> Self {
        RowCatalog::new(rows.into_iter().collect())
    }
}

impl Catalog for RowCatalog {
    fn schema(&self, name: &str) -> Option<String> {
        Self::pick(self.rows.iter().map(|r| r.schema.as_str()), name).map(str::to_string)
    }

    fn table(&self, schema: &str, name: &str) -> Option<Table> {
        let in_schema = || self.rows.iter().filter(|r| r.schema == schema);
        let table = Self::pick(in_schema().map(|r| r.table.as_str()), name)?;
        Some(Table {
            name: table.to_string(),
            columns: in_schema()
                .filter(|r| r.table == table)
                .map(|r| Column {
                    name: r.column.clone(),
                    target_type: r.target_type.clone(),
                    source_type: r.source_type.clone(),
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(schema: &str, table: &str, column: &str) -> CatalogRow {
        CatalogRow {
            schema: schema.into(),
            table: table.into(),
            column: column.into(),
            target_type: "INTEGER".into(),
            source_type: None,
        }
    }

    #[test]
    fn names_match_exactly_then_ignoring_case() {
        let cat = RowCatalog::new(vec![
            row("CDM", "PERSON", "A"),
            row("CDM", "VISIT", "V"),
            row("CDM", "PERSON", "B"),
        ]);
        assert_eq!(cat.schema("cdm").as_deref(), Some("CDM"));
        let person = cat.table("CDM", "person").unwrap();
        assert_eq!(person.name, "PERSON");
        let columns: Vec<&str> = person.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(columns, ["A", "B"]);
        assert!(cat.table("CDM", "concept").is_none());
        assert!(
            cat.table("cdm", "PERSON").is_none(),
            "the schema as Catalog::schema spells it"
        );

        // Two spellings: only an exact name finds one.
        let cat: RowCatalog = [row("S", "t", "A"), row("S", "T", "B")]
            .into_iter()
            .collect();
        assert_eq!(cat.table("S", "T").unwrap().columns[0].name, "B");
        assert!(cat.table("S", "Tt").is_none());
        assert_eq!(cat.schemas(), ["S"]);
    }

    #[test]
    fn tsv_lines_are_rows() {
        let cat = RowCatalog::from_tsv(
            "CDM\tPERSON\tPERSON_ID\tINTEGER\n\nCDM\tPERSON\tNAME\t NVARCHAR \ttext(30)\n",
        )
        .unwrap();
        assert_eq!(cat.rows().len(), 2);
        assert_eq!(cat.rows()[1].target_type, "NVARCHAR");
        assert_eq!(
            cat.rows()[1].source_type,
            Some(NType::Text {
                max_units: Some(30),
                fixed: false
            })
        );
        assert_eq!(cat.rows()[0].source_type, None);
        assert!(RowCatalog::from_tsv("").unwrap().is_empty());
    }

    #[test]
    fn errors_name_the_line() {
        let err =
            RowCatalog::from_tsv("CDM\tPERSON\tPERSON_ID\tINTEGER\n\nCDM\tPERSON\n").unwrap_err();
        assert_eq!(err.line, 3);
        assert_eq!(err.error, RowError::Fields { found: 2 });
        assert_eq!(
            err.to_string(),
            "catalog line 3: expected schema<TAB>table<TAB>column<TAB>type[<TAB>source_type], \
             got 2 field(s)"
        );
        let err = RowCatalog::from_tsv("S\tT\tC\tINTEGER\tint7").unwrap_err();
        assert_eq!(err.line, 1);
        assert!(matches!(err.error, RowError::SourceType(_)), "{err}");
        assert!(err
            .to_string()
            .starts_with("catalog line 1: unknown type `int7`"));
        assert_eq!(
            "S\t\tC\tINTEGER".parse::<CatalogRow>(),
            Err(RowError::Fields { found: 4 })
        );
    }

    #[test]
    fn split_leaves_the_source_type_to_the_caller() {
        let (row, source) = CatalogRow::split("S\tT\tC\tINTEGER\t boolean ").unwrap();
        assert_eq!(row.source_type, None);
        assert_eq!(source, Some("boolean"));
        assert_eq!(CatalogRow::split("S\tT\tC\tINTEGER\t").unwrap().1, None);
    }
}
