-- A CHECK of the shape `B1 OR … OR col IS NOT NULL` holds `col` to a value in every row the WHERE's
-- top-level tests prove each other branch false of: an equality with a literal, or a test that
-- keeps no NULL of a column. A CHECK passes where it is NULL, so a branch the WHERE leaves unknown
-- proves nothing, and a parameter's value is unknown. One disabled, or added WITH NOCHECK, which
-- leaves the rows there unchecked, holds nothing.
create table orgs (id int not null primary key, name nvarchar(20) null);
create table tokens (
  id int not null primary key,
  org_id int null,
  kind varchar(10) not null check (kind in ('service', 'user', 'refresh')),
  name nvarchar(20) null,
  secret nvarchar(20) null,
  user_id int null,
  constraint tokens_name check (kind <> 'service' or name is not null),
  constraint tokens_secret check (secret is not null or not (kind = 'service')),
  constraint tokens_user check (kind not in ('user', 'refresh') or user_id is not null)
);
insert into orgs values (1, N'a'), (2, null);
insert into tokens values (1, 1, 'service', N'svc', N's3cret', null), (2, 1, 'user', null, null, 7), (3, 2, 'refresh', null, null, 8), (4, null, 'user', N'named', null, 9);
create table members (
  id int not null primary key,
  active bit not null,
  note nvarchar(20) null,
  reason nvarchar(20) null,
  deleted_at datetime2 null,
  deleted_by nvarchar(20) null,
  nick nvarchar(20) null,
  check (active = 0 or note is not null),
  check (active = 1 or reason is not null),
  check (deleted_at is null or deleted_by is not null),
  check (nick is not null)
);
insert into members values (1, 1, N'n', null, null, null, N'x'), (2, 0, null, N'r', '2024-01-01', N'admin', N'y');
create table drafts (id int not null primary key, kind varchar(10) not null, title nvarchar(20) null);
insert into drafts values (1, 'post', null);
alter table drafts with nocheck add constraint drafts_title check (kind <> 'post' or title is not null);
create table notes (id int not null primary key, kind varchar(10) not null, body nvarchar(20) null, constraint notes_body check (kind <> 'x' or body is not null));
alter table notes nocheck constraint notes_body;
insert into notes values (1, 'x', null);
create table pairs (id int not null primary key, kind varchar(10) not null, extra varchar(10) null, val varchar(10) null, check (kind <> 'a' or extra <> 'x' or val is not null));
insert into pairs values (1, 'a', null, null), (2, 'a', 'y', null);
-- A table with no key.
create table events (kind varchar(10) not null, name nvarchar(20) null, constraint events_name check (kind <> 'service' or name is not null));
insert into events values ('service', N'e'), ('other', null);
