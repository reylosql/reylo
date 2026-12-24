-- A filtered unique index is a key of the rows its filter keeps: a statement whose own tests imply the
-- filter, and hold its columns to values, returns one row at most. Three members share a tenant and
-- an email, two of them deleted, and any number may have no code. A CHECK holds `note` to a value of
-- each member with that email, and team 3 has no members, so a left join's ON finds one row at most
-- of it and makes `note` NULL.
create table members (
  id int not null primary key,
  tenant int not null,
  email nvarchar(40) not null,
  code nvarchar(20) null,
  status varchar(10) collate Latin1_General_CI_AS null,
  tier varchar(10) collate Latin1_General_BIN2 null,
  is_default bit not null,
  deleted_at datetime2 null,
  note nvarchar(20) null,
  constraint members_note check (email <> N'x' or note is not null)
);
create unique index members_live on members (tenant, email) where deleted_at is null;
create unique index members_code on members (code) where code is not null;
create unique index members_default on members (tenant) where is_default = 1 and deleted_at is null;
create unique index members_active on members (email) where status = 'active';
create unique index members_tier on members (email, tenant) where tier in ('gold', 'silver');
create unique index members_kept on members (tenant, status) where status <> 'gone';
insert into members (id, tenant, email, code, status, tier, is_default, deleted_at, note) values
  (1, 1, N'x', N'c1', 'active', 'gold', 1, null, N'a'),
  (2, 1, N'x', null, 'gone', 'GOLD', 1, '2026-01-02', N'b'),
  (3, 1, N'x', null, 'gone', null, 0, '2026-01-03', N'c'),
  (4, 1, N'y', null, 'Paused', 'silver', 0, null, null),
  (5, 2, N'x', N'c2', null, 'gold', 0, null, N'd'),
  (6, 2, N'z', null, null, null, 0, '2026-01-04', null);
create table teams (id int not null primary key, tenant int not null, deleted_at datetime2 null);
insert into teams values (1, 1, null), (2, 2, null), (3, 3, null);
-- An index SQL Server has disabled holds nothing apart, filtered or not.
create table paused (id int not null primary key, k int not null, gone bit not null);
create unique index paused_k on paused (k) where gone = 0;
alter index paused_k on paused disable;
insert into paused values (1, 1, 0), (2, 1, 0);
