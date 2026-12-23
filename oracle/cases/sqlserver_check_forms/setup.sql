-- Each form a CHECK most often ties a column to another in, and rows that would break a rule that
-- took one for more than it says. The same tables and statements stand in check_forms,
-- mysql_check_forms, sqlite_check_forms and sqlserver_check_forms, and are typed alike there: one
-- branch per kind, a kind that is exempt, two conditions that agree (T-SQL compares
-- no two, so each is a branch), a column no value is given for,
-- and a flag. A CHECK is NULL, and passes, where the statement leaves a branch unknown; `'DRAFT'`
-- and `'draft  '` are the exempt kind under some collations, so they prove nothing on any database.
create table orgs (id integer not null primary key, name varchar(20) null);
create table shapes (
  id integer not null primary key,
  kind varchar(20) not null,
  radius integer null,
  side integer null,
  check (kind = 'circle' and radius is not null and side is null or kind = 'square' and side is not null and radius is null or kind = 'blob')
);
create table posts (
  id integer not null primary key,
  org_id integer null,
  status varchar(20) not null,
  published_at varchar(20) null,
  archived_by varchar(20) null,
  check (status = 'draft' or published_at is not null),
  check (status = 'archived' and archived_by is not null or status <> 'archived' and archived_by is null)
);
create table contacts (id integer not null primary key, email varchar(20) null, phone varchar(20) null, check (email is not null or phone is not null));
create table members (id integer not null primary key, active bit not null, note varchar(20) null, reason varchar(20) null, check (active = 0 or note is not null), check (active = 1 or reason is not null));
insert into orgs values (1, 'a'), (2, null);
insert into shapes values (1, 'circle', 3, null), (2, 'square', null, 4), (3, 'blob', null, null);
insert into posts values (1, 1, 'draft', null, null), (2, 1, 'published', '2026-01-02', null), (3, 2, 'archived', '2026-01-01', 'ann'), (4, null, 'queued', '2026-02-01', null), (5, 2, 'draft  ', '2026-02-02', null);
insert into contacts values (1, 'a@example.com', null), (2, null, '555'), (3, 'b@example.com', '556');
insert into members values (1, 1, 'n', null), (2, 0, null, 'r');
-- A collation that takes `w` for `v` where it ignores accents, and not where it doesn't.
create table swedish (id integer not null primary key, kind varchar(20) collate Finnish_Swedish_CI_AI not null, name varchar(20) null, check (kind = 'wine' or name is not null));
insert into swedish values (1, 'wine', null), (2, 'vine', null);
create table swedish_accents (id integer not null primary key, kind varchar(20) collate Finnish_Swedish_CI_AS not null, name varchar(20) null, check (kind = 'wine' or name is not null));
insert into swedish_accents values (1, 'wine', null), (2, 'vine', 'n');
-- Two number columns compared with each other.
create table order_lines (id integer not null primary key, ordered integer not null, shipped integer not null, reason varchar(20) null, check (ordered = shipped or reason is not null));
insert into order_lines values (1, 5, 5, null), (2, 5, 6, 'short');
-- `"kind"` is a string where the batch turns quoted identifiers off, and a session that joins a NULL
-- as '' computes a persisted column again.
create table quoted (id integer not null primary key, kind varchar(20) not null, name varchar(20) null, check (kind = 'open' or name is not null));
insert into quoted values (1, 'open', null), (2, 'shut', 'n');
create table joined_up (id integer not null primary key, a varchar(10) null, b varchar(10) null, ab as (a + b) persisted, note varchar(20) null, check (ab <> 'x' or note is not null));
insert into joined_up (id, a, b, note) values (1, 'x', null, null), (2, 'x', '', 'n');
-- The same column as a key of its own.
create table joined_key (id integer not null primary key, a varchar(10) null, b varchar(10) null, ab as (a + b) persisted, note varchar(20) null, check (ab <> 'x' or note is not null));
create unique index joined_key_ab on joined_key (ab);
insert into joined_key (id, a, b, note) values (1, 'x', null, null), (2, 'x', '', 'n');
