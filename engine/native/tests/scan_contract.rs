//! An external Rust host can build and take apart the plan and its catalogs
//! without knowing how the CLI identifies a foreign key check.

use reylo_engine::scans::{Btree, Op, PgCatalog, Planned, Scan, SqliteCatalog};

#[test]
fn a_host_can_construct_and_match_the_plan_and_catalogs() {
    let scan = Scan {
        table: "items".into(),
        alias: None,
        join: false,
        condition: None,
        columns: vec!["owner_id".into()],
    };
    assert_eq!(scan.message("SQLite"), "SQLite reads every row of items: no index serves its filter on owner_id");
    let plan = Planned { scans: vec![scan], unchecked: None, reads: None };
    let Planned { mut scans, unchecked, reads } = plan;
    assert!(unchecked.is_none() && reads.is_none());
    let Scan { table, alias, join, condition, columns } = scans.pop().unwrap();
    assert_eq!(table, "items");
    assert!(alias.is_none() && !join && condition.is_none());
    assert_eq!(columns, ["owner_id"]);

    let pg = PgCatalog {
        roots: Default::default(),
        leading: Default::default(),
        index_leading: Default::default(),
        textual: Default::default(),
        predicates: Default::default(),
    };
    let PgCatalog { roots, leading, index_leading, textual, predicates } = pg;
    assert!(roots.is_empty() && leading.is_empty() && index_leading.is_empty() && textual.is_empty() && predicates.is_empty());

    let sqlite = SqliteCatalog { roots: Default::default(), leading: Default::default() };
    assert!(reylo_engine::scans::sqlite(&[], &[], &sqlite).is_empty());
    let SqliteCatalog { roots, leading } = sqlite;
    assert!(roots.is_empty() && leading.is_empty());

    let op = Op { addr: 1, opcode: "OpenRead".into(), p1: 0, p2: 2, p3: 0 };
    let Op { addr, opcode, p1, p2, p3 } = op;
    assert_eq!((addr, opcode.as_str(), p1, p2, p3), (1, "OpenRead", 0, 2, 0));
    let tree = Btree { table: "items".into(), columns: vec!["owner_id".into()], index: true };
    let Btree { table, columns, index } = tree;
    assert_eq!(table, "items");
    assert_eq!(columns, ["owner_id"]);
    assert!(index);
}
