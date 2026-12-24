-- A string compared with a TIMESTAMP column is read in the session's time_zone: the CHECK ran in
-- a session at +05:30, where '2024-01-01 00:00:00' is 18:30 UTC the day before, and a session at
-- UTC reads the same text as the row's own instant.
create table tsv (id int primary key, ts timestamp not null, x varchar(10), check (ts <> '2024-01-01 00:00:00' or x is not null));
set session time_zone = '+05:30';
insert into tsv values (1, '2024-01-01 05:30:00', null);
set session time_zone = '+00:00';
insert into tsv values (2, '2024-01-02 00:00:00', null);
