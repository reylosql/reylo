-- An integer the statement writes, as a literal or as literals folded, that a JavaScript number cannot hold exactly, past 2^53 - 1 either way, is a 64-bit integer, which comes back a BigInt; one within it stays a number. It stays a 64-bit integer through a subquery, a WITH query and a CASE.
create table t (id integer primary key, n integer);
insert into t values (1, 1), (2, null);
