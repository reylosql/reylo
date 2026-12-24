-- RETURNING reads the row the statement wrote from registers, and its subqueries read their FROM items
-- by cursors. SQLite numbers the two apart, so a column of the row can have a view's number.
create table customers (id integer primary key, name text not null, email text not null) strict;
create table orders (id integer primary key, customer_id integer not null references customers (id), status text not null, total real not null, note text, coupon text, city text) strict;
create view customer_totals as select c.id, c.name, c.email, total(o.total) as spent, count(o.id) as orders, count(o.note) as notes, count(o.coupon) as coupons from customers c left join orders o on o.customer_id = c.id group by c.id;
insert into customers (id, name, email) values (1, 'Ann', 'ann@example.com'), (2, 'Bo', 'bo@example.com');
insert into orders (id, customer_id, status, total, note, coupon, city) values (1, 1, 'open', 5.0, null, null, null), (2, 1, 'paid', 7.5, 'call first', 'TEN', 'Oslo'), (3, 2, 'open', 1.0, null, 'X', null);
