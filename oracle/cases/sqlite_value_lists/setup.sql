-- A value list is what a CHECK keeps a column to, and it survives whatever picks one of the values.
create table orgs (id integer primary key, status text not null check (status in ('draft', 'live', 'gone')), tier text check (tier is null or tier in ('free', 'paid')), live integer not null check (live in (0, 1)));
create table notes (id integer primary key, org_id int not null, status text check (status in ('live', 'gone')));
insert into orgs (id, status, tier, live) values (1, 'draft', null, 0), (2, 'live', 'free', 1), (3, 'live', 'paid', 0), (4, 'gone', 'paid', 1);
insert into notes (id, org_id, status) values (1, 1, 'live'), (2, 2, null), (3, 2, 'gone');
insert into orgs (id, status, live) values (5, 'live', '1'), (6, 'live', 1.0);
create view live_orgs as select id, status, live from orgs where live = 1;
create view feed_view as select 'org' as kind, status from orgs union all select 'note', status from notes;
-- NOCASE lets another case into a list, a column of no affinity a REAL into one of whole numbers, and a
-- NUMERIC one stores that as the whole number.
create table loose (id integer primary key, tag text collate nocase not null check (tag in ('a', 'b')), n not null check (n in (0, 1)), flag numeric not null check (flag in (0, 1)), done boolean not null check (done in (0, 1)), r real not null check (r in (0, 1)), word text not null check (word in ('1', 2)));
insert into loose values (1, 'A', 1.0, 1.0, 1, 1, '1'), (2, 'b', 0, '0', 0, 0, 2);
create table sized (id integer primary key, n int not null check (n in (1, 2)), twice int generated always as (n * 2) virtual check (twice in (2, 4)));
insert into sized (id, n) values (1, 1), (2, 2);
-- A bare column is a test that it is not 0, TRUE of every other number.
create table counts (id integer primary key, qty integer not null check (qty and qty < 100), n integer not null check (n and n in (1, 2)), off integer not null check (not off));
insert into counts values (1, 5, 1, 0), (2, -3, 2, 0);
-- A list of a negative number, of a wider one, and of one value alone.
create table votes (id int primary key, vote smallint not null check (vote in (-1, 0, 1)), big bigint not null check (big in (1, 2)), one int not null check (one = 1), kind text not null check (kind = 'post'));
insert into votes values (1, -1, 1, 1, 'post'), (2, 0, 2, 1, 'post'), (3, 1, 2, 1, 'post');
