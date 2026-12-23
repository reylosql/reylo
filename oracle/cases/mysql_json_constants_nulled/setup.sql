-- A constant a ROLLUP groups by, and one an outer join or no rows may leave out.
create table payment (id int primary key, kind varchar(20) not null, latin varchar(20) character set latin1 not null, note varchar(20), cost decimal(8,2) not null, ratio double not null, big bigint unsigned not null, flag tinyint(1) not null, state enum('on', 'off') not null, day date not null);
insert into payment values (1, 'card', 'a', null, 3.10, 0.5, 5, 1, 'on', '2026-01-02'), (2, 'bank', 'b', 'late', 4.00, 1, 6, 0, 'off', '2026-01-03'), (3, 'card', 'c', 'gift', 0.00, 2.5, 7, 1, 'on', '2026-01-04');
