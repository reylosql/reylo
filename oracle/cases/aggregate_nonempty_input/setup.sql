-- An aggregate other than count is NULL over a group of no rows, and over one of some rows only as
-- its argument is. A group holds a row where a GROUP BY formed it from rows, where the FROM always
-- holds a row and no WHERE drops it, and where the HAVING keeps only groups that count a row of
-- their own. The query an aggregate belongs to is the one whose columns it reads, and a statement
-- the engine drafts to read a value inside JSON may leave out that query's WHERE. `customers` and
-- `orders` hold no row in one of the oracle's states, and `drafts` in any.
create table customers (id int primary key, tier int not null, note text);
create table orders (id int primary key, customer_id int not null references customers (id), amount int);
create table drafts (id int primary key, check (false));
create view customer_totals as select sum(id) as s, json_agg(id) as j from customers having count(*) > 0;
create view none_over_five as select max(x) as m from (values (1)) v (x) where x > 5;
