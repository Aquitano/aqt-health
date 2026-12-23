use aqt_core::pagination::{Cursor, SortOrder};
use serde::Serialize;
use serde::de::DeserializeOwned;
use utoipa::ToSchema;

/// The rows of a list to read. `S` is the type of its sort value.
#[derive(Debug, Clone)]
pub enum Paging<S> {
    /// Only the row that sorts last.
    Latest,
    Page {
        limit: u32,
        order: SortOrder,
        after: Option<Cursor<S>>,
    },
}

impl<S> Paging<S> {
    /// Every row, oldest first.
    pub(crate) const ALL: Self = Self::Page { limit: u32::MAX, order: SortOrder::Asc, after: None };

    pub(crate) fn order(&self) -> SortOrder {
        match self {
            Self::Latest => SortOrder::Desc,
            Self::Page { order, .. } => *order,
        }
    }

    pub(crate) fn after(&self) -> Option<&Cursor<S>> {
        match self {
            Self::Latest => None,
            Self::Page { after, .. } => after.as_ref(),
        }
    }

    fn limit(&self) -> u32 {
        match self {
            Self::Latest => 1,
            Self::Page { limit, .. } => *limit,
        }
    }

    /// One row more than the page holds shows that another page follows.
    pub(crate) fn fetch_limit(&self) -> i64 {
        match self {
            Self::Latest => 1,
            Self::Page { limit, .. } => i64::from(*limit) + 1,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub meta: PageMeta,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = ReadResponseMeta)]
pub struct PageMeta {
    pub count: usize,
    pub limit: usize,
    /// The field the items are sorted by.
    pub sort: &'static str,
    pub order: SortOrder,
    /// Present when another page follows.
    pub next_cursor: Option<String>,
}

impl<T> Page<T> {
    /// `rows` are the result of reading [`Paging::fetch_limit`] rows. `position` gives the sort value and
    /// id of one.
    pub(crate) fn new<S: Serialize + DeserializeOwned>(
        paging: &Paging<S>,
        sort: &'static str,
        mut rows: Vec<T>,
        position: impl FnOnce(&T) -> (S, i64),
    ) -> Self {
        let (limit, order) = (paging.limit() as usize, paging.order());
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        let next_cursor = rows.last().filter(|_| has_more).map(|last| {
            let (sort_value, last_id) = position(last);
            Cursor { sort_value, last_id, order }.encode()
        });
        Self { meta: PageMeta { count: rows.len(), limit, sort, order, next_cursor }, items: rows }
    }
}
