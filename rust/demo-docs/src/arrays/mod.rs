//! The docs' arrays of more than one dimension, in a project of their own, whose file asks for them.

use reylo::Nested;

#[reylo::sqlx::sql("select cells from grids where id = :id::int")]
pub mod get_grid {}

#[reylo::sqlx::sql("insert into grids (cells) values (:cells::int[])")]
pub mod add_grid {}

#[reylo::sqlx::sql("insert into grids :grids::rows(cells int[] not null) returning cells")]
pub mod add_grids {}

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
    let hollow = || vec![Nested::List(Vec::new()), Nested::List(Vec::new())];
    let refused = add_grid::Query { cells: hollow() }.run(pool).await.unwrap_err().to_string();
    assert!(refused.contains("a Postgres array can't keep an empty list inside another"), "{refused}");
    let rows = |cells| add_grids::Query { grids: vec![add_grids::Grid { cells }] };
    assert_eq!(rows(cells_of(&grid)).run(pool).await?[0].cells, grid.cells);
    let refused = rows(vec![Nested::List(Vec::new()), Nested::List(Vec::new())]).run(pool).await.unwrap_err().to_string();
    assert!(refused.contains("a Postgres array can't keep an empty list inside another"), "{refused}");
    Ok(())
}

fn cells_of(grid: &get_grid::Row) -> Vec<Nested<Option<i32>>> {
    grid.cells.clone()
}
