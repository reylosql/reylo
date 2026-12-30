-- An IF or a CASE with a BIT among its results: the server types it by its other results, DECIMAL
-- beside a number, and returns the BIT's own bytes in it; where every result is a BIT it prepares
-- a BIT and may send a number. Such a column is of no known type. A coalesce and an ifnull return
-- digits, and an IF or a CASE with no BIT keeps its type. Any other BIT a statement computes is
-- prepared as a BIT and returns its bytes or the decimal digits of its number, which are of no known
-- type either: the digits where a function (`coalesce`) or a window call makes it, where a
-- temporary table keeps it, as under a DISTINCT, a GROUP BY that sorts or a window, and where the
-- `max` or the `min` of a column of a view, a derived table or a WITH query is grouped.
create table flags (id int primary key, n tinyint not null, enabled bit(1) not null, mask bit(64) not null);
-- Such a call in a view, a derived table or a WITH query sends digits through it too, under a BIT
-- type that names no schema, where `max` there sends the BIT's bytes: read as a column, by name or
-- through `*`, a BIT computed there is of no known type, and the table's own column stays a BIT.
create view flag_digits as select id, coalesce(mask, mask) as digits, mask from flags;
-- A view over a table's own BIT columns, each a BIT in a document too.
create view flag_columns as select id, enabled, mask from flags;
