-- Without ONLY_FULL_GROUP_BY a GROUP BY by position may name a constant beside a *, and a ROLLUP
-- by position nulls the column at that position in its summary row, which the engine's probe of
-- the statement without its subquery items keeps naming.
create table positions (label varchar(10) not null, id int primary key);
create table coded (id int primary key, code varchar(10) not null unique, note varchar(10));
