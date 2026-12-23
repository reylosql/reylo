-- MySQL compares a DOUBLE column, or a string column, with an integer as a double: above 2^53
-- two integers are one double, so the WHERE's `d = 9007199254740992` and the CHECK's
-- `d = 9007199254740993` are both TRUE of the same row.
create table dbl (id int primary key, d double not null, x varchar(10), check (d = 9007199254740993 or x is not null));
insert into dbl values (1, 9007199254740992, null), (2, 1, 'one');
create table strnum (id int primary key, s varchar(30) not null, x varchar(10), check (s = 9007199254740993 or x is not null));
insert into strnum values (1, '9007199254740992', null), (2, '5', 'five');
create table dec_exact (id int primary key, d decimal(20, 0) not null, x varchar(10), check (d = 9007199254740993 or x is not null));
insert into dec_exact values (1, 9007199254740992, 'ok');
-- A float the CHECK's `<>` reads.
create table fne (id int primary key, f double not null, x varchar(10), check (f <> 9007199254740993 or x is not null));
insert into fne values (1, 9007199254740992, 'y');
-- IGNORE turns a CHECK's refusal into a warning: the row is left out, never written.
create table ig (id int primary key, kind varchar(10) not null, name varchar(10), check (kind <> 'x' or name is not null));
insert ignore into ig values (1, 'x', null);
insert into ig values (2, 'y', null);
update ignore ig set kind = 'x' where id = 2;
