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
-- A CHECK runs in each writer's session: a timestamp literal against a timestamptz key is converted in that session's time zone.
create table tzk (id timestamptz primary key check (id = timestamp '2026-01-01'));
set time zone 'UTC';
insert into tzk values ('2026-01-01 00:00:00+00');
set time zone 'America/New_York';
insert into tzk values ('2026-01-01 05:00:00+00');
reset time zone;
-- A cast over another value is a conversion run at each write, in the writer's time zone.
create table tzc (id timestamptz primary key check (id = (timestamp '2026-01-01')::timestamptz));
set time zone 'UTC';
insert into tzc values ('2026-01-01 00:00:00+00');
set time zone 'America/New_York';
insert into tzc values ('2026-01-01 05:00:00+00');
reset time zone;
