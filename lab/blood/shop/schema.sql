create table customers (id integer primary key, email text not null unique, name text not null, tier text not null default 'free' check (tier in ('free', 'pro')), avatar blob, prefs text);
create table orders (id integer primary key, customer_id integer not null references customers (id), total real not null, paid integer not null default 0, placed_at text not null default current_timestamp);
insert into customers (email, name, tier) values ('ada@example.com', 'Ada', 'pro'), ('bob@example.com', 'Bob', 'free');
insert into orders (customer_id, total, paid) values (1, 19.5, 1), (1, 4.25, 0);
create table visits (id integer primary key, at datetime not null default current_timestamp, day date, seen timestamptz, checked date check (typeof(checked) = 'text'));
insert into visits values (1, '2026-01-02 03:04:05', '2026-01-02', '2026-01-02T03:04:05Z', '2026-01-03'), (2, 1767323045, null, null, '2026-01-04');
create table people (id integer primary key, given text not null, family text not null);
create table files (id integer primary key, raw blob not null, price numeric, weight real, token uuid);
create table events (id integer primary key, payload text not null);
