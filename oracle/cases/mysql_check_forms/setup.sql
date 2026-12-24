-- Each form a CHECK most often ties a column to another in, and rows that would break a rule that
-- took one for more than it says. The same tables and statements stand in check_forms,
-- mysql_check_forms, sqlite_check_forms and sqlserver_check_forms, and are typed alike there: one
-- branch per kind, a kind that is exempt, two conditions that agree, a column no value is given for,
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
  check ((status = 'archived') = (archived_by is not null))
);
create table contacts (id integer not null primary key, email varchar(20) null, phone varchar(20) null, check (email is not null or phone is not null));
create table members (id integer not null primary key, active boolean not null, note varchar(20) null, reason varchar(20) null, check (not active or note is not null), check (active or reason is not null));
insert into orgs values (1, 'a'), (2, null);
insert into shapes values (1, 'circle', 3, null), (2, 'square', null, 4), (3, 'blob', null, null);
insert into posts values (1, 1, 'draft', null, null), (2, 1, 'published', '2026-01-02', null), (3, 2, 'archived', '2026-01-01', 'ann'), (4, null, 'queued', '2026-02-01', null), (5, 2, 'draft  ', '2026-02-02', null);
insert into contacts values (1, 'a@example.com', null), (2, null, '555'), (3, 'b@example.com', '556');
insert into members values (1, 1, 'n', null), (2, 0, null, 'r');
-- The default collation takes 'DRAFT' for 'draft', and one that pads takes 'draft  ' for it too.
insert into posts values (6, 1, 'Draft', null, null);
create table padded (id integer primary key, status varchar(20) collate utf8mb4_general_ci not null, published_at varchar(20), check (status = 'draft' or published_at is not null));
insert into padded values (1, 'draft', null), (2, 'DRAFT  ', null), (3, 'queued', 'x');
create table seats (id integer primary key, plan enum('free', 'paid', 'trial') not null, invoice varchar(20), check (plan = 'free' or invoice is not null));
insert into seats values (1, 'free', null), (2, 'paid', 'i');
-- A number compared with a condition is 1 or 0 where it equals one, and where it differs may be 5.
create table shifts (id integer primary key, on_call boolean not null, phone varchar(20), check (on_call = (phone is not null)));
insert into shifts values (1, true, '5'), (2, false, null);
create table levels (id integer primary key, level integer not null, note varchar(20), check (level <> (note is null)));
insert into levels values (1, 5, null), (2, 0, null), (3, 1, 'n');
-- Two number columns compared with each other, which is no comparison of a flag with a condition.
create table order_lines (id integer not null primary key, ordered integer not null, shipped integer not null, reason varchar(20), check (ordered = shipped or reason is not null));
insert into order_lines values (1, 5, 5, null), (2, 5, 6, 'short');
create table versions (id integer not null primary key, seen integer not null, latest integer not null, note varchar(20), check (seen <> latest or note is not null));
insert into versions values (1, 1, 2, null), (2, 1, 1, 'n');
create table stock (id integer not null primary key, counted integer, booked integer, reason varchar(20), check ((counted = booked) = (reason is null)));
insert into stock values (1, 5, 5, null), (2, 5, 6, 'r');
-- Collations of one language, which take `i` for `j`, `ch` for `c` and `ccs` for `cscs`; and a
-- binary one, whose rows of the same kinds the CHECK tells apart.
create table roman (id integer primary key, kind varchar(20) collate utf8mb4_roman_ci not null, name varchar(20), check (kind = 'jay' or name is not null));
insert into roman values (1, 'jay', null), (2, 'iay', null);
create table lithuanian (id integer primary key, kind varchar(20) collate utf8mb4_lithuanian_ci not null, name varchar(20), check (kind = 'ch' or name is not null));
insert into lithuanian values (1, 'ch', null);
create table hungarian (id integer primary key, kind varchar(20) collate utf8mb4_hu_0900_ai_ci not null, name varchar(20), check (kind = 'ccs' or name is not null));
insert into hungarian values (1, 'ccs', null);
create table binaries (id integer primary key, kind varchar(20) collate utf8mb4_bin not null, name varchar(20), check (kind = 'ch' or name is not null));
insert into binaries values (1, 'ch', null), (2, 'c', 'n');
create table swedish (id integer primary key, kind varchar(20) character set latin1 collate latin1_swedish_ci not null, name varchar(20), check (kind = 'vip' or name is not null));
insert into swedish values (1, 'vip', null), (2, 'wip', 'n');
-- A number compared with a condition that is NULL is NULL, and the CHECK passes, whatever the number.
create table opted (id integer primary key, active integer not null, kind varchar(20), note varchar(20), check (active = (kind = 'a') or note is not null));
insert into opted values (1, 5, null, null), (2, 5, 'a', 'kept'), (3, 1, 'a', null), (4, 0, 'b', null);
-- In a WHERE, a NOT NULL date's `is null` is a test for the zero date, and in a CHECK it is none.
set session sql_mode = '';
create table zeros (id int primary key, closed_at datetime not null, note varchar(20), check (closed_at is not null or note is not null));
insert into zeros values (1, '0000-00-00 00:00:00', null), (2, '2026-01-01', null);
set session sql_mode = default;
