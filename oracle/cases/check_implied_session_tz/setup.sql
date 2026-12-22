-- A composite over timestamptz prints its CHECK's constant in the session's TimeZone.
create type tz1 as (t timestamptz);
create table tv (id int primary key, v tz1 not null, note text, constraint tv_note check (v <> '("2024-01-01 00:00:00+00")'::tz1 or note is not null));
insert into tv values (1, '("2024-01-01 00:00:00+00")', 'n'), (2, '("2024-01-02 00:00:00+00")', null);
