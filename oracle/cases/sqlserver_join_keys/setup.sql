-- Orders and the accounts they name. Each pair of accounts below is two rows a comparison that
-- converts the key can find for one order: ids 16777216 and 16777217 are one real, codes '01' and
-- '1' one int, bins 'a' and 'A' one value under a case-insensitive collation, and three accounts
-- share a parent and an owner. An order's `roll` is another account each time it is read.
create table account (
  id int not null primary key,
  parent int null,
  owner_id int not null,
  code varchar(10) collate Latin1_General_CI_AS null,
  bin varchar(10) collate Latin1_General_100_BIN2 null,
  constraint account_code unique (code),
  constraint account_bin unique (bin)
);
insert into account (id, parent, owner_id, code, bin) values (1, 1, 1, 'x', 'a'), (2, 1, 1, '01', 'A'), (3, 2, 2, '1', 'b'), (16777216, 2, 1, null, 'c'), (16777217, 1, 2, 'y', 'd');
create table ord (
  id int not null primary key,
  acct int null,
  sku int null,
  wide bigint null,
  small smallint null,
  ratio real null,
  num int null,
  tag varchar(10) collate Latin1_General_CI_AS null,
  utag nvarchar(10) collate Latin1_General_CI_AS null,
  grp int null,
  d decimal(38, 0) null,
  dn numeric(38, 0) null,
  adj as id + 1,
  roll as 1 + abs(checksum(newid())) % 2
);
insert into ord (id, acct, sku, wide, small, ratio, num, tag, utag, grp, d, dn) values
  (1, 2, 7, 2, 2, 16777216, 1, 'x', N'x', 1, 1, 1),
  (2, 1, 9, 1, 1, 16777217, 1, 'y', N'y', 1, 2, 2),
  (3, null, null, null, null, null, null, null, null, 2, null, null);
-- Two keys a comparison that rounds to no decimal place would make one: 1.2 and 1.4.
create table prices (id int not null primary key, k decimal(38, 10) not null, constraint prices_k unique (k));
insert into prices values (1, 1.2), (2, 1.4), (3, 2);
-- A table with its history, which holds each id once for each time it changed.
create table versioned (
  id int not null primary key,
  v int null,
  s datetime2 generated always as row start not null,
  e datetime2 generated always as row end not null,
  period for system_time (s, e)
) with (system_versioning = on (history_table = dbo.versioned_history));
insert into versioned (id, v) values (1, 1);
update versioned set v = 2 where id = 1;
update versioned set v = 3 where id = 1;
-- Two rows shared a code until one changed, and only then did a unique index hold the codes apart: as
-- of the instant they were written, both have code 7. The history also holds a second row of id 1 at
-- that instant, as a transaction leaves that inserts an id another deletes after it began.
create table coded (
  id int not null primary key,
  code int not null,
  s datetime2 generated always as row start not null,
  e datetime2 generated always as row end not null,
  period for system_time (s, e)
) with (system_versioning = on (history_table = dbo.coded_history));
insert into coded (id, code) values (1, 7), (2, 7);
waitfor delay '00:00:00.050';
update coded set code = 8 where id = 2;
create unique index coded_code on coded (code);
alter table coded set (system_versioning = off);
insert into coded_history (id, code, s, e) select id, 9, s, sysutcdatetime() from coded where id = 1;
alter table coded set (system_versioning = on (history_table = dbo.coded_history, data_consistency_check = off));
create table items (
  acct int not null,
  sku int not null,
  title nvarchar(20) null,
  primary key (acct, sku)
);
insert into items values (1, 7, N'a'), (1, 9, N'b'), (2, 7, N'c'), (2, 9, N'd');
-- A unique index that holds only its filter's rows, one whose only key column is id, and one disabled.
create table soft (id int not null primary key, k int not null, deleted bit not null);
create unique index soft_k on soft (k) where deleted = 0;
insert into soft values (1, 2, 0), (2, 2, 1), (3, 2, 1);
create table incl (id int not null, k int not null);
create unique index incl_id on incl (id) include (k);
insert into incl values (1, 2), (2, 2);
create table dis (id int not null, k int not null);
create unique index dis_k on dis (k);
alter index dis_k on dis disable;
insert into dis values (1, 2), (2, 2);
-- A computed column that is half a key, which two rows of one tenant share the other half of.
create table labels (id int not null primary key, tenant int not null, name varchar(10) not null, slug as lower(name) persisted);
create unique index labels_slug on labels (tenant, slug);
insert into labels (id, tenant, name) values (1, 1, 'A'), (2, 1, 'B'), (3, 2, 'A');
go
-- A view has no key of its own.
create view owners as select owner_id as id, id as account from account;
