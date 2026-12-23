-- A CHECK that keeps a TEXT column to a list makes a read of it a union of literals, as on Postgres
-- (check_unions), where the column compares strings byte by byte, as SQLite's default collation
-- does. A TEXT column stores a number as text, and no blob equals a string, so a table that is not
-- STRICT holds no other value. A bare parameter written whole to such a column is that union too.
create table orders (
  id integer primary key,
  status text not null check (status in ('open', 'paid')),
  tier varchar(10) check (tier is null or tier in ('free', 'pro')),
  plan text not null default 'a' check (plan in ('a', 'b', 'c') and plan <> 'c' and plan in ('a', 'b')),
  phase text not null default 'new' check (phase = 'new' or phase = 'old'),
  note text
);
insert into orders (id, status, tier) values (1, 'open', null), (2, 'paid', 'pro');
create table strict_orders (id integer primary key, status text not null check (status in ('open', 'paid'))) strict;
insert into strict_orders values (1, 'open');
-- NOCASE lets 'OPEN' by, and RTRIM 'open  '.
create table loose (id integer primary key, nocase text collate nocase check (nocase in ('open', 'paid')), rtrimmed text collate rtrim check (rtrimmed in ('open', 'paid')), cast_down text check (lower(cast_down) in ('open', 'paid')), compared text check (compared collate nocase in ('open', 'paid')));
insert into loose values (1, 'OPEN', 'open  ', 'Open', 'OPEN');
-- A number's list, a list beside another column's test, and a column with no type.
create table others (id integer primary key, level integer check (level in (1, 2)), kind text check (kind in ('a', 'b') or level = 1), untyped check (untyped in ('a', 'b')), digits text check (digits in (1, 2)));
insert into others values (1, 1, 'zzz', 'a', 1), (2, 2, 'b', 'b', '2');
create view open_orders as select id, status as state from orders where status = 'open';
-- A trigger's INSTEAD OF writes a view as it likes.
create trigger open_orders_insert instead of insert on open_orders begin insert into orders (id, status) values (new.id, 'open'); end;
-- A list of one, and two lists of a column, one with a number, which the column holds as text.
create table lists (id integer primary key, one text not null check (one in ('only')), mixed text check (mixed in ('1', '2') and mixed in ('1', 2)));
insert into lists values (1, 'only', '1'), (2, 'only', '2');
-- An OR of equalities, with NULL let by before them.
create table spelled (id integer primary key, first text check (first is null or first = 'a' or first = 'b'), middle text check (middle = 'a' or middle is null or middle = 'b'));
insert into spelled values (1, 'a', null), (2, null, 'b');
-- A trigger that writes the row itself, in lower case, and skips the statement's.
create table lowered (id integer primary key, s text check (s in ('open', 'paid')));
create trigger lowered_insert before insert on lowered when new.s <> lower(new.s) begin insert into lowered values (new.id, lower(new.s)); select raise(ignore); end;
