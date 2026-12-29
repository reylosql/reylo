create table customers (id integer primary key, email text not null unique, name text not null, tier text not null default 'free' check (tier in ('free', 'pro')), avatar blob, prefs text);
create table orders (id integer primary key, customer_id integer not null references customers (id), total real not null, paid integer not null default 0, placed_at text not null default current_timestamp);
insert into customers (email, name, tier) values ('ada@example.com', 'Ada', 'pro'), ('bob@example.com', 'Bob', 'free');
insert into orders (customer_id, total, paid) values (1, 19.5, 1), (1, 4.25, 0);
