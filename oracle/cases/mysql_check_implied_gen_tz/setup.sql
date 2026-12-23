-- A virtual generated column is computed when it is read: a TIMESTAMP's text is the reading
-- session's time zone's, so the CHECK read another text than a later session does.
create table gts (id int primary key, ts timestamp not null, kind varchar(30) as (cast(ts as char)) virtual, name varchar(10), check (kind <> '2024-01-01 00:00:00' or name is not null));
set session time_zone = '+05:30';
insert into gts (id, ts, name) values (1, '2024-01-01 05:30:00', null);
set session time_zone = '+00:00';
