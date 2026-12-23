-- Each form a CHECK most often ties a column to another in, and rows that would break a rule that
-- took one for more than it says. The same tables and statements stand in check_forms,
-- mysql_check_forms, sqlite_check_forms and sqlserver_check_forms, and are typed alike there: one
-- branch per kind, a kind that is exempt, two conditions that agree, a column no value is given for,
-- and a flag. A CHECK is NULL, and passes, where the statement leaves a branch unknown; `'DRAFT'`
-- and `'draft  '` are the exempt kind under some collations, so they prove nothing on any database.
create table orgs (id integer not null primary key, name text null);
create table shapes (
  id integer not null primary key,
  kind text not null,
  radius integer null,
  side integer null,
  check (kind = 'circle' and radius is not null and side is null or kind = 'square' and side is not null and radius is null or kind = 'blob')
);
create table posts (
  id integer not null primary key,
  org_id integer null,
  status text not null,
  published_at text null,
  archived_by text null,
  check (status = 'draft' or published_at is not null),
  check ((status = 'archived') = (archived_by is not null))
);
create table contacts (id integer not null primary key, email text null, phone text null, check (email is not null or phone is not null));
create table members (id integer not null primary key, active boolean not null, note text null, reason text null, check (not active or note is not null), check (active or reason is not null));
insert into orgs values (1, 'a'), (2, null);
insert into shapes values (1, 'circle', 3, null), (2, 'square', null, 4), (3, 'blob', null, null);
insert into posts values (1, 1, 'draft', null, null), (2, 1, 'published', '2026-01-02', null), (3, 2, 'archived', '2026-01-01', 'ann'), (4, null, 'queued', '2026-02-01', null), (5, 2, 'draft  ', '2026-02-02', null);
insert into contacts values (1, 'a@example.com', null), (2, null, '555'), (3, 'b@example.com', '556');
insert into members values (1, true, 'n', null), (2, false, null, 'r');
-- A varchar column, whose list the server prints under casts, and an enum.
create type plan as enum ('free', 'paid', 'trial');
create table seats (
  id integer primary key,
  tier varchar(10) not null,
  plan plan not null,
  card text,
  invoice text,
  check ((tier in ('gold', 'silver')) = (card is not null)),
  check (plan = 'free' or invoice is not null)
);
insert into seats values (1, 'gold', 'paid', 'c', 'i'), (2, 'basic', 'free', null, null);
create table shifts (id integer primary key, on_call boolean not null, phone text, check (on_call = (phone is not null)));
insert into shifts values (1, true, '5'), (2, false, null);
-- A list each of whose elements a cast cuts, and a list of none, which a row of NULLs passes.
create table members2 (id integer primary key, kind text, nick text, name text, check (nick is not null), check (kind <> 'service' or name is not null));
insert into members2 values (1, 'ser', 'n', null), (2, 'service', 'n', 'x');
-- A char column, which `=` and IN compare without the spaces at a literal's end, and an array of text
-- with them: the stored 'A' is 'A ' to the CHECK, and is not among `array['A ']`.
create table padded (id integer primary key, k char(3) not null, note text, check (k = 'A ' or note is not null));
insert into padded values (1, 'A', null), (2, 'B', 'x');
-- A range type of the database's own, whose empty range has many spellings.
create type hours as range (subtype = int4);
create table shifted (id integer primary key, h hours not null, note text, check (h = 'empty' or note is not null));
insert into shifted values (1, 'empty', null), (2, '[1,2)', 'n');
