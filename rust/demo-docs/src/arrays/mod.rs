//! The docs' arrays of more than one dimension, in a project of their own, whose file asks for them.

use reylo::Nested;

#[reylo::sqlx::sql("select cells from grids where id = :id::int")]
pub mod get_grid {}

#[reylo::sqlx::sql("insert into grids (cells) values (:cells::int[])")]
pub mod add_grid {}

#[reylo::sqlx::sql("insert into grids :grids::rows(cells int[] not null) returning cells")]
pub mod add_grids {}

/// A row type of the crate's own.
#[derive(serde::Serialize)]
pub struct Cells {
    pub cells: Vec<Nested<Option<i32>>>,
}

#[reylo::sqlx::sql("insert into grids :grids::rows(cells int[] not null) returning cells")]
pub mod add_cells {
    pub struct Params {
        pub grids: Vec<crate::arrays::Cells>,
    }
}

#[reylo::sqlx::sql("select tags from :input::row(tags text[] not null)")]
pub mod tags {}

/// One whose array is inside a composite.
#[derive(serde::Serialize)]
pub struct Book {
    pub sheets: Vec<Cells>,
}

#[reylo::sqlx::sql("select (sheets[1]).cells as cells from :input::row(sheets sheet[] not null)")]
pub mod first_sheet {
    pub struct Params {
        pub input: crate::arrays::Book,
    }
}

pub async fn grids(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    let grid = get_grid::Query { id: 1 }.run(pool).await?.expect("a grid");
    let cells: &Vec<Nested<Option<i32>>> = &grid.cells;
    assert_eq!(cells, &[vec![Some(1), Some(2)].into(), vec![Some(3), None].into()]);
    for line in &grid.cells {
        match line {
            Nested::List(cells) => println!("arrays      {} cells", cells.len()),
            Nested::Item(cell) => println!("arrays      {cell:?}"),
        }
    }

    let cells = vec![vec![1, 2].into(), vec![3, 4].into()];
    assert_eq!(add_grid::Query { cells }.run(pool).await?, 1);
    // Postgres would keep each of these as an array of no dimensions.
    let refused = add_grid::Query { cells: hollow() }.run(pool).await.unwrap_err().to_string();
    assert!(refused.contains("a Postgres array can't keep an empty list inside another"), "{refused}");
    let rows = |cells| add_grids::Query { grids: vec![add_grids::Grid { cells }] };
    assert_eq!(rows(cells_of(&grid)).run(pool).await?[0].cells, grid.cells);
    let own = |cells| add_cells::Query { grids: vec![Cells { cells }] };
    assert_eq!(own(cells_of(&grid)).run(pool).await?[0].cells, grid.cells);
    for refused in [rows(hollow()).run(pool).await.unwrap_err().to_string(), own(hollow()).run(pool).await.unwrap_err().to_string()] {
        assert!(refused.contains("the member cells can't be sent: a Postgres array can't keep an empty list inside another"), "{refused}");
    }
    let book = |cells| first_sheet::Query { input: Book { sheets: vec![Cells { cells }] } };
    assert_eq!(book(cells_of(&grid)).run(pool).await?.expect("a row").cells.as_ref(), Some(&grid.cells));
    let refused = book(hollow()).run(pool).await.unwrap_err().to_string();
    assert!(refused.contains("the member sheets holds a cells that can't be sent: a Postgres array can't keep an empty list inside another"), "{refused}");
    // Inside a row, Postgres would keep the list as a text, `["b"]`.
    let mixed = vec![Nested::Item(None), vec![Some("b".to_string())].into()];
    let refused = tags::Query { input: tags::Input { tags: mixed } }.run(pool).await.unwrap_err().to_string();
    assert!(refused.contains("the member tags can't be sent: a Postgres array has lists of one length"), "{refused}");
    Ok(())
}

fn hollow<T>() -> Vec<Nested<T>> {
    vec![Nested::List(Vec::new()), Nested::List(Vec::new())]
}

fn cells_of(grid: &get_grid::Row) -> Vec<Nested<Option<i32>>> {
    grid.cells.clone()
}
