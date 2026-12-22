-- MySQL converts an integer compared with a YEAR, DATE or DATETIME column to that type, so two
-- different integers can be one value: 24 and 2024 are the year 2024, 240102 and 20240102 the
-- date 2024-01-02.
create table yr (id int primary key, y year not null, x varchar(10), check (y = 2024 or x is not null));
insert into yr values (1, 2024, null), (2, 1999, 'old');
create table dt (id int primary key, d date not null, x varchar(10), check (d = 240102 or x is not null));
insert into dt values (1, '2024-01-02', null), (2, '2023-05-05', 'old');
create table dtm (id int primary key, t datetime not null, x varchar(10), check (t = 20240102 or x is not null));
insert into dtm values (1, '2024-01-02 00:00:00', null), (2, '2023-05-05 00:00:00', 'old');
create table tm (id int primary key, t time not null, x varchar(10), check (t = 100 or x is not null));
insert into tm values (1, '00:01:00', null), (2, '05:00:00', 'old');
