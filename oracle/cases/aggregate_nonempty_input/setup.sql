-- An aggregate over a group of no rows is NULL (or 0 for count), and over a group of rows is NULL
-- only as its argument is. A group holds a row where a GROUP BY formed it from rows, where the FROM
-- always holds a row and no WHERE removes one, and where the HAVING keeps only groups that count a
-- row of their own. `customers` and `orders` are empty in the oracle's empty state; `drafts` never
-- holds a row.
create table customers (id int primary key, tier int not null, note text);
create table orders (id int primary key, customer_id int not null references customers (id), amount int);
create table drafts (id int primary key, check (false));
