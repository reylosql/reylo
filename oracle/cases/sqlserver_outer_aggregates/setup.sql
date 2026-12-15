-- An aggregate in a subquery whose argument reads a column of the query around it aggregates that
-- query, and the subquery returns a row per row it reads; one that reads only its own columns, or
-- none, aggregates the subquery, which returns one row.
create table customers (
  id int not null primary key,
  name nvarchar(50) null,
  profile xml null,
  a int null,
  b int null
);
create table orders (
  id int not null primary key,
  customer_id int not null,
  amount int not null
);
create table users (
  id int not null primary key,
  name nvarchar(40) not null
);
create table posts (
  id int not null primary key,
  user_id int not null,
  created datetime2(3) not null
);
create table payments (
  id int not null primary key,
  user_id int not null,
  amount decimal(10, 2) not null
);
insert into customers values (1, N'a', N'<p tier="1"/>', 1, 2), (2, N'b', null, null, 5), (3, null, N'<p tier="3"/>', null, null);
insert into orders values (1, 1, 10), (2, 1, 20), (3, 2, 30);
insert into users values (1, N'Ada'), (2, N'Grace');
insert into posts values (1, 1, '2026-01-01'), (2, 1, '2026-02-01');
insert into payments values (1, 1, 5), (2, 1, 6.50);
