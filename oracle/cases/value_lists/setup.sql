-- A value list is what a CHECK keeps a column to, and it survives whatever picks one of the values.
create table orgs (id int primary key, status text not null check (status in ('draft', 'live', 'gone')), tier varchar(9) check (tier is null or tier in ('free', 'paid')), live smallint not null check (live in (0, 1)));
create table notes (id int primary key, org_id int not null, status text check (status in ('live', 'gone')));
insert into orgs (id, status, tier, live) values (1, 'draft', null, 0), (2, 'live', 'free', 1), (3, 'live', 'paid', 0), (4, 'gone', 'paid', 1);
insert into notes (id, org_id, status) values (1, 1, 'live'), (2, 2, null), (3, 2, 'gone');
create view live_orgs as select id, status, live from orgs where live = 1;
create view feed_view as select 'org'::text as kind, status from orgs union all select 'note', status from notes;
-- A char pads what it lists, a nondeterministic collation takes another string for one, and a table a
-- user's `=` compares is no list the CHECK keeps.
create table padded (id int primary key, code char(3) not null check (code in ('a', 'b')), name text not null);
insert into padded values (1, 'a', 'x'), (2, 'b', 'y');
create collation loose (provider = icu, locale = 'und-u-ka-shifted-ks-level1', deterministic = false);
create table marks (id int primary key, mark text collate loose not null check (mark in ('ab', 'c')));
insert into marks values (1, 'a-b'), (2, 'AB'), (3, 'c');
-- A rule returns rows of its own, and a trigger on a view what it makes.
create table ruled (id int primary key, status text not null check (status in ('on', 'off')));
create table ruled_log (id int primary key, status text not null);
create rule redirect as on insert to ruled do instead insert into ruled_log values (new.id, 'moved') returning ruled_log.*;
-- A generated column is computed by each read.
create table sized (id int primary key, n int not null check (n in (1, 2)), twice int generated always as (n * 2) stored check (twice in (2, 4)));
insert into sized (id, n) values (1, 1), (2, 2);
-- An enum's labels, which a cast to text writes.
create type level as enum ('low', 'high');
create table tasks (id int primary key, level level not null, status text not null check (status in ('open', 'done')));
insert into tasks values (1, 'low', 'open'), (2, 'high', 'done');
-- A list of a negative number, of a wider one, and of one value alone.
create table votes (id int primary key, vote smallint not null check (vote in (-1, 0, 1)), big bigint not null check (big in (1, 2)), one int not null check (one = 1), kind text not null check (kind = 'post'));
insert into votes values (1, -1, 1, 1, 'post'), (2, 0, 2, 1, 'post'), (3, 1, 2, 1, 'post');
create table wide (n int not null check (n = 1::bigint));
insert into wide values (1);
