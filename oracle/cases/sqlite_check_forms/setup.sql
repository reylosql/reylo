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
create table members (id integer not null primary key, active integer not null, note text null, reason text null, check (active = 0 or note is not null), check (active = 1 or reason is not null));
insert into orgs values (1, 'a'), (2, null);
insert into shapes values (1, 'circle', 3, null), (2, 'square', null, 4), (3, 'blob', null, null);
insert into posts values (1, 1, 'draft', null, null), (2, 1, 'published', '2026-01-02', null), (3, 2, 'archived', '2026-01-01', 'ann'), (4, null, 'queued', '2026-02-01', null), (5, 2, 'draft  ', '2026-02-02', null);
insert into contacts values (1, 'a@example.com', null), (2, null, '555'), (3, 'b@example.com', '556');
insert into members values (1, 1, 'n', null), (2, 0, null, 'r');
-- Columns that take 'OPEN' and 'open  ' for 'open'.
create table tickets (id integer primary key, state text not null collate nocase, stage text not null collate rtrim, closed_by text, staged_by text, check (state = 'open' or closed_by is not null), check (stage = 'open' or staged_by is not null));
insert into tickets values (1, 'OPEN', 'open  ', null, null), (2, 'done', 'done', 'ann', 'bob');
-- A column declared `boolean`, whose affinity is NUMERIC, taken as a truth value; one of a STRICT
-- table; and a number written as text, which a TEXT column holds as text.
create table flags (id integer primary key, on_call boolean not null, phone text, tier text not null, perk text, check (not on_call or phone is not null), check (tier = '1' or perk is not null));
insert into flags values (1, true, '5', '1', null), (2, false, null, '01', 'p');
create table strict_posts (id integer primary key, status text not null, published_at text, check (status = 'draft' or published_at is not null)) strict;
insert into strict_posts values (1, 'draft', null), (2, 'live', 'x');
-- A generated column a read computes again, and a view, whose rows are its query's.
create table generated (id integer primary key, raw text not null, kind text generated always as (lower(raw)) virtual, name text, check (kind <> 'a' or name is not null));
insert into generated (id, raw, name) values (1, 'A', 'n'), (2, 'b', null);
create view live_posts as select * from posts where status = 'published';
-- A number compared with a condition is 1 or 0 where it equals one, and where it differs may be 5.
create table shifts (id integer primary key, on_call boolean not null, phone text, check (on_call = (phone is not null)));
insert into shifts values (1, true, '5'), (2, false, null);
create table levels (id integer primary key, level integer not null, note text, check (level <> (note is null)));
insert into levels values (1, 5, null), (2, 0, null), (3, 1, 'n');
-- Two number columns compared with each other, which is no comparison of a flag with a condition.
create table order_lines (id integer not null primary key, ordered integer not null, shipped integer not null, reason text, check (ordered = shipped or reason is not null));
insert into order_lines values (1, 5, 5, null), (2, 5, 6, 'short');
create table versions (id integer not null primary key, seen integer not null, latest integer not null, note text, check (seen <> latest or note is not null));
insert into versions values (1, 1, 2, null), (2, 1, 1, 'n');
create table stock (id integer not null primary key, counted integer, booked integer, reason text, check ((counted = booked) = (reason is null)));
insert into stock values (1, 5, 5, null), (2, 5, 6, 'r');
-- `not in ()` is true of a row of NULLs an outer join adds.
create table shifts2 (id integer primary key, note text, phone text, check (phone is not null));
insert into shifts2 values (1, 'n', '5');
-- A number compared with a condition that is NULL is NULL, and the CHECK passes, whatever the number.
create table opted (id integer primary key, active integer not null, kind text, note text, check (active = (kind = 'a') or note is not null));
insert into opted values (1, 5, null, null), (2, 5, 'a', 'kept'), (3, 1, 'a', null), (4, 0, 'b', null);
-- Text an integer column keeps is false where it is no number, and is not 0: a flag as a truth value
-- and one compared with 0 are two tests.
create table loose_flags (id integer primary key, active integer, note text, reason text, check (active <> 0 or note is not null), check (not active or reason is not null));
insert into loose_flags values (1, '', null, null), (2, 'true', null, null), (3, 0, 'n', null), (4, 1, null, 'r');
create table agreed (id integer primary key, active integer not null, note text, check ((active <> 0) = (note is null)));
insert into agreed values (1, '', null), (2, 0, 'n'), (3, 1, null);
-- '-1.0' is another text than '-1', and two integers past 64 bits are one REAL.
create table spelled (id integer primary key, t text not null, n numeric not null, note text, big text, check (t <> -1 or note is not null), check (n = 9223372036854775808 or big is not null));
insert into spelled values (1, '-1.0', 9223372036854775808, null, null), (2, '-1', 1, 'n', 'b');
-- A negated value that is NULL where no arm of its CASE is taken.
create table ledger (id integer primary key, status integer not null, amount integer not null, note text, check (amount <> -(case when status = 1 then 1 end) or note is not null));
insert into ledger values (1, 0, -1, null), (2, 1, 5, null);
