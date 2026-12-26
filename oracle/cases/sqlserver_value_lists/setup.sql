-- A CHECK compares strings without case, so it lists none of a string column's; a whole number is itself.
create table orgs (id int primary key, status varchar(9) not null check (status in ('draft', 'live', 'gone')), tier varchar(9), live int not null check (live in (0, 1)), flag bit not null default 1 check (flag in (0, 1)));
create table notes (id int primary key, org_id int not null, status varchar(9) check (status in ('live', 'gone')));
-- A list of a negative number, of a wider one, and of one value alone.
create table votes (id int primary key, vote smallint not null check (vote in (-1, 0, 1)), big bigint not null check (big in (1, 2)), one int not null check (one = 1), kind varchar(9) not null check (kind = 'post'));
insert into votes values (1, -1, 1, 1, 'post'), (2, 0, 2, 1, 'post'), (3, 1, 2, 1, 'post');
-- A constant beside an nchar is an nvarchar, which pads nothing.
create table padded (id int primary key, code nchar(3) not null);
insert into padded values (1, N'zz'), (2, N'a');
insert into orgs (id, status, tier, live) values (1, 'draft', null, 0), (2, 'live', 'free', 1), (3, 'live', 'paid', 0), (4, 'gone', 'paid', 1);
insert into notes (id, org_id, status) values (1, 1, 'live'), (2, 2, null), (3, 2, 'gone');
insert into orgs (id, status, live) values (5, 'LIVE', 0.4);
insert into orgs (id, status, live) values (6, 'live', '1');
GO
create view live_orgs as select id, status, live from orgs where live = 1;
GO
create view feed_view as select 'org' as kind, status from orgs union all select 'note', status from notes;
GO
