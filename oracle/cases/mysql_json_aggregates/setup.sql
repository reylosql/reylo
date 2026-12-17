-- An aggregate the statement writes into a JSON document it builds is as NULL as the same aggregate
-- selected beside it: `sum`, `avg`, `min` and `max` follow their argument where every group holds a
-- row (`mysql_grouped_aggregates`, `mysql_having_rows`), though the server flags each nullable. Only
-- a statement's own aggregates do: one in a scalar subquery may be the outer query's, or read none
-- of its rows. JSON a column holds may be JSON's null, which a document holds as a null whatever
-- the column says.
create table stores (id int primary key, name varchar(20) not null);
create table sales (id int primary key, store int not null, qty int not null, amt decimal(12,2), at datetime not null, doc json not null, bits bit(4) not null, ratio double not null);
insert into stores values (1, 'a'), (2, 'b'), (3, 'c'), (4, 'd');
insert into sales values (1, 1, 1, null, '2026-01-01 00:00:00', '{"a": 1}', b'1010', 1.5), (2, 1, 2, null, '2026-01-02 00:00:00', 'null', b'1', 2), (3, 2, 2, 3.41, '2026-01-03 00:00:00', '[1]', b'0', 0), (4, 2, 4, null, '2026-01-04 00:00:00', 'null', b'11', -1), (5, 3, 8, 0, '2026-01-05 00:00:00', '"x"', b'1', 1e300);
create view uncertain as select store, if(rand() < 0.5, amt, null) as amt from sales;
