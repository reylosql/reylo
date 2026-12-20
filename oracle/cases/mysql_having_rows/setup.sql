-- Over a group with no row `sum`, `avg`, `min`, `max` and `json_arrayagg` are NULL and `count` is 0.
-- A HAVING that is never true of such a group keeps only groups that hold a row: one strict in such
-- an aggregate, or a comparison of `count` with a number that leaves out 0. So under it, as under a
-- plain GROUP BY and over no FROM and no WHERE, `json_arrayagg` is never NULL and `sum`, `avg`,
-- `min` and `max` are as NULL as their argument. The group also holds a row where an argument the
-- HAVING reads that way is not NULL: `count(amt) > 0` and `max(amt) > 0` each make `sum(amt)` never
-- NULL. Only where the argument is the same in both places, and reads one value in each: a call, a
-- parameter or a column that a merged table computes with one may answer each read otherwise, and
-- MySQL reads a constant column of a merged table as its value on a row an outer join
-- null-extends, where `count(p.m) > 0` passes beside a `count(p.m)` of 0. An aggregate of a scalar
-- subquery's HAVING that reads only the outer query's columns is the outer query's.
create table stores (id int primary key, open tinyint not null);
create table sales (id int primary key, store int not null, qty int not null, amt decimal(12,2), tax int, sku varchar(8));
create table pending like sales;
insert into stores values (1, 1), (2, 1), (3, 0), (4, 1), (5, 0), (6, 0);
insert into sales values (1, 1, 1, null, null, 'A'), (2, 1, 2, null, 2, null), (3, 2, 2, 3.41, null, 'C'), (4, 2, 4, null, null, 'D'), (5, 3, 8, 0, 3, 'E'), (6, 4, 7, -3.90, 0, null), (7, 5, 0, 1.1, 8, 'G'), (8, 5, 0, 3.11, null, 'e');
create view shown as select * from sales;
create view uncertain as select id, store, qty, if(rand() < 0.5, amt, null) as amt, tax from sales;
