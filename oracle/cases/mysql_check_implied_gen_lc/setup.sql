-- A virtual generated column of a day's name is computed in the reading session's lc_time_names.
create table glc (id int primary key, d date not null, kind varchar(30) as (date_format(d, '%W')) virtual, name varchar(10), check (kind <> 'Monday' or name is not null));
set session lc_time_names = 'de_DE';
insert into glc (id, d, name) values (1, '2024-01-01', null);
set session lc_time_names = 'en_US';
