-- A CHECK compares strings without case, so it lists none of a string column's; a whole number is itself.
create table orgs (id int primary key, status varchar(9) not null check (status in ('draft', 'live', 'gone')), tier varchar(9), live int not null check (live in (0, 1)), flag tinyint(1) not null default 1 check (flag in (0, 1)), small tinyint unsigned check (small in (1, 2)));
create table notes (id int primary key, org_id int not null, status varchar(9) check (status in ('live', 'gone')));
insert into orgs (id, status, tier, live) values (1, 'draft', null, 0), (2, 'live', 'free', 1), (3, 'live', 'paid', 0), (4, 'gone', 'paid', 1);
insert into notes (id, org_id, status) values (1, 1, 'live'), (2, 2, null), (3, 2, 'gone');
insert into orgs (id, status, live, small) values (5, 'LIVE', 0.4, '2'), (6, 'live', '1', 1.4);
create view live_orgs as select id, status, live from orgs where live = 1;
create view feed_view as select 'org' as kind, status from orgs union all select 'note', status from notes;
create table sized (id int primary key, n int not null check (n in (1, 2)), twice int generated always as (n * 2) virtual check (twice in (2, 4)), loose int check (loose in (1, 2)) not enforced);
insert into sized (id, n, loose) values (1, 1, 7), (2, 2, 1);
-- A list of a negative number, of a wider one, and of one value alone.
create table votes (id int primary key, vote smallint not null check (vote in (-1, 0, 1)), big bigint not null check (big in (1, 2)), one int not null check (one = 1), kind varchar(9) not null check (kind = 'post'));
insert into votes values (1, -1, 1, 1, 'post'), (2, 0, 2, 1, 'post'), (3, 1, 2, 1, 'post');
