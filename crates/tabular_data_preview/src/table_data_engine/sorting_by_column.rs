use ui::table_row::TableRow;

use crate::types::{AnyColumn, DataRow, TableCell};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum SortDirection {
    Asc,
    Desc,
}

/// Config or currently active sorting
#[derive(Debug, Clone, Copy)]
pub struct AppliedSorting {
    /// 0-based column index
    pub col_idx: AnyColumn,
    /// Direction of sorting (asc/desc)
    pub direction: SortDirection,
}

pub fn sort_data_rows(
    content_rows: &[TableRow<TableCell>],
    mut data_row_ids: Vec<DataRow>,
    sorting: AppliedSorting,
) -> Vec<DataRow> {
    data_row_ids.sort_by(|&a, &b| {
        let row_a = &content_rows[*a];
        let row_b = &content_rows[*b];

        // Keep missing/null cells at the bottom regardless of sort direction.
        let val_a = row_a
            .get(sorting.col_idx)
            .and_then(|tc| tc.display_value())
            .map(|tc| tc.as_str());
        let val_b = row_b
            .get(sorting.col_idx)
            .and_then(|tc| tc.display_value())
            .map(|tc| tc.as_str());

        match (val_a, val_b) {
            (Some(a), Some(b)) => {
                let cmp = a.cmp(b);
                match sorting.direction {
                    SortDirection::Asc => cmp,
                    SortDirection::Desc => cmp.reverse(),
                }
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.0.cmp(&b.0),
        }
    });

    data_row_ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_nulls_last_in_both_directions() {
        let rows = vec![
            TableRow::from_vec(vec![TableCell::Virtual], 1),
            TableRow::from_vec(vec![TableCell::Generated("beta".into())], 1),
            TableRow::from_vec(vec![TableCell::Generated("alpha".into())], 1),
            TableRow::from_vec(vec![TableCell::Virtual], 1),
        ];
        let ids = vec![DataRow(0), DataRow(1), DataRow(2), DataRow(3)];

        let asc = sort_data_rows(
            &rows,
            ids.clone(),
            AppliedSorting {
                col_idx: AnyColumn(0),
                direction: SortDirection::Asc,
            },
        );
        assert_eq!(asc, vec![DataRow(2), DataRow(1), DataRow(0), DataRow(3)]);

        let desc = sort_data_rows(
            &rows,
            ids,
            AppliedSorting {
                col_idx: AnyColumn(0),
                direction: SortDirection::Desc,
            },
        );
        assert_eq!(desc, vec![DataRow(1), DataRow(2), DataRow(0), DataRow(3)]);
    }
}
