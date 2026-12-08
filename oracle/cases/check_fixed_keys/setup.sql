-- A key column a validated CHECK holds to one value, and NOT NULL, needs no conjunct to pin it.
create table leader (name text primary key default 'default' check (name = 'default'), leader_id text not null);
create table singleton (id int primary key default 1 check (id = 1), v text not null);
create table unvalidated (id int primary key, v text);
alter table unvalidated add constraint unvalidated_one check (id = 1) not valid;
create table su (k text unique check (k = 'a'), v int);
create table two (id int primary key check (id = 1 or id = 2));
create table lowered (name text primary key check (lower(name) = 'default'));
-- A CHECK passes where it is NULL: `id = NULL` holds every row to no value.
create table cnull (id int primary key check (id = null::int));
insert into cnull values (1), (2);
